import base64
import io
import unittest
from email.message import Message
from unittest.mock import Mock

from bridge import Bridge
from mesh_checks import MESH_OPTIONS, prepare_mesh, serve_mesh
from runtime import Runtime
from model_routes import model_routes

MESH_MODEL = "vision-flito-3d"


class MeshTests(unittest.TestCase):
    def setUp(self):
        self.request = {"model": MESH_MODEL, "image": base64.b64encode(b"\x89PNG\r\n\x1a\nabc").decode(),
                        "pipeline": "256", "output_format": "glb"}

    def test_mesh_not_offered_for_chat(self):
        runtime = Mock()
        runtime.probe.return_value = ({"http": 200}, {"data": [
            {"id": alias, "apibond": {"apis": ["openai"]}} for alias in ("chat", MESH_MODEL, "triposr-onnx")]})
        runtime.routing_status.return_value = {"modelRoutes": {}}
        models = Runtime.models(runtime, 12345)
        self.assertEqual(models["chatIds"], ["chat"])
        self.assertEqual(models["apiIds"]["mesh"], [MESH_MODEL, "triposr-onnx"])
        self.assertEqual(models["meshOptions"], MESH_OPTIONS)
        self.assertEqual(models["meshOptions"]["triposr-onnx"]["defaultSize"], "64")
        specs = {alias: {"apis": ["openai"], "bindings": []} for alias in MESH_OPTIONS}
        routes = model_routes({"models": specs}, (specs, {}))
        self.assertTrue(all(m["apis"] == ["mesh"] for m in routes["models"]))

    def test_triposr_options_and_alias_check(self):
        for value in ("64", "128"):
            request = {**self.request, "model": "triposr-onnx", "pipeline": value}
            self.assertEqual(prepare_mesh(request), request)
        for value in ("256", "512", 64, None):
            with self.assertRaises(ValueError):
                prepare_mesh({**request, "pipeline": value})
        runtime, handler = Mock(), Mock()
        runtime.models.return_value = {"apiIds": {"mesh": [MESH_MODEL]}}
        serve_mesh(handler, Bridge(runtime, "t"*43), request)
        handler.reply.assert_called_once_with(400, {"error": "unknown_model"})
        runtime._open.assert_not_called()

    def test_bad_inputs(self):
        for invalid in ({"model": "chat"}, {"model": []}, {"pipeline": "64"}, {"image": "not a picture"}, {"image": "AA=="}, {"path": "/status"},
                        {"pipeline": "2048"}, {"output_format": "html"}, {"output_format": []}):
            with self.assertRaises(ValueError):
                prepare_mesh({**self.request, **invalid})

    def test_mesh_stream_and_busy_flag(self):
        runtime, handler = Mock(), Mock()
        runtime.gateway_port.return_value = 12345
        handler.wfile = io.BytesIO()
        bridge = Bridge(runtime, "t"*43)
        bridge.testing = True
        serve_mesh(handler, bridge, self.request)
        handler.reply.assert_called_with(409, {"error": "busy"})
        bridge.testing = False
        runtime.models.return_value = {"apiIds": {"mesh": []}}
        serve_mesh(handler, bridge, self.request)
        handler.reply.assert_called_with(400, {"error": "unknown_model"})
        runtime._open.assert_not_called()
        runtime.models.return_value = {"apiIds": {"mesh": [MESH_MODEL]}}
        blob = b"glTF" + (2).to_bytes(4, "little") + (70012).to_bytes(4, "little") + bytes(70000)
        response = io.BytesIO(blob)
        response.status = 200
        response.headers = Message()
        response.headers["Content-Type"] = "model/gltf-binary"
        runtime._open.return_value = response
        serve_mesh(handler, bridge, self.request)
        runtime._open.assert_called_once_with("/v1/images/edits", 12345, self.request, timeout=300)
        self.assertEqual(handler.wfile.getvalue(), blob)
        self.assertFalse(bridge.testing)
