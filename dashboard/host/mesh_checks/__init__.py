"""Image-to-3D checks. See apps/dashboard/docs/mesh.md."""

from base64 import b64decode
from http.client import HTTPException
from urllib.error import HTTPError

# Form choices only. Meshes owns engine selection and execution.
MESH_OPTIONS = {
    "vision-flito-3d": {"sizes": ["128", "256", "512"], "defaultSize": "256"},
    "triposr-onnx": {"sizes": ["64", "128"], "defaultSize": "64"},
}
MESH_MIME = {"glb": "model/gltf-binary", "obj": "model/obj", "ply": "application/octet-stream"}
MAX_IMAGE = 10 * 1024 * 1024


def prepare_mesh(body):
    if (not isinstance(body, dict) or set(body) != {"image", "model", "pipeline", "output_format"}
            or not isinstance(body["model"], str) or body["model"] not in MESH_OPTIONS
            or body["pipeline"] not in MESH_OPTIONS[body["model"]]["sizes"]
            or body["output_format"] not in tuple(MESH_MIME) or not isinstance(body["image"], str)):
        raise ValueError("invalid mesh request")
    image = b64decode(body["image"], validate=True)
    if len(image) > MAX_IMAGE or not image.startswith((b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff")):
        raise ValueError("invalid image")
    return body


def serve_mesh(handler, bridge, body):
    try:
        prepared = prepare_mesh(body)
    except ValueError:
        handler.reply(400, {"error": "invalid_request"})
        return
    with bridge.lock:
        if bridge.busy():
            handler.reply(409, {"error": "busy"})
            return
        bridge.testing = True
    started = False
    try:
        runtime = bridge.runtime
        port = runtime.gateway_port()
        if prepared["model"] not in runtime.models(port)["apiIds"].get("mesh", []):
            handler.reply(400, {"error": "unknown_model"})
            return
        with runtime._open("/v1/images/edits", port, prepared, timeout=300) as response:
            mime = MESH_MIME[body["output_format"]]
            if response.status != 200 or response.headers.get_content_type() != mime:
                handler.reply(502, {"error": "invalid_mesh"})
                return
            first = response.read(65536)
            if not first.startswith({"glb": b"glTF", "ply": b"ply", "obj": (b"#", b"v ")}[body["output_format"]]):
                handler.reply(502, {"error": "invalid_mesh"})
                return
            started = True
            handler.send_response(200)
            handler.send_header("Content-Type", mime)
            handler.send_header("Cache-Control", "no-store")
            if mime == MESH_MIME["glb"]:
                handler.send_header("Content-Length", str(int.from_bytes(first[8:12], "little")))
            handler.end_headers()
            handler.wfile.write(first)
            while chunk := response.read(256 * 1024):
                handler.wfile.write(chunk)
    except HTTPError as error:
        error.close()
        handler.reply(error.code if error.code in (400, 413, 429, 503) else 502, {"error": "mesh_failed"})
    except (OSError, HTTPException, ValueError):
        if not started:
            handler.reply(502, {"error": "mesh_failed"})
        else:
            handler.close_connection = True
    finally:
        with bridge.lock:
            bridge.testing = False
