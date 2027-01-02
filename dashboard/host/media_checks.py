"""Read image generation results and relay video results from the local gateway."""

import base64
import json
import re
from http.client import HTTPException
from urllib.error import HTTPError


MAX_IMAGE = 24 * 1024 * 1024
VIDEO_ID = r"[A-Za-z0-9_-]{1,200}"
VIDEO_ROUTE = re.compile(rf"/videos/({VIDEO_ID})(/content)?")
VIDEO_STATUSES = {"queued", "in_progress", "completed", "failed", "cancelled"}


def read_image(response, result, response_format):
    raw = response.read(MAX_IMAGE + 1)
    result["truncated"] = len(raw) > MAX_IMAGE
    if result["truncated"]:
        return
    try:
        rows = json.loads(raw)["data"]
        if not isinstance(rows, list) or not 1 <= len(rows) <= 10:
            return
        if response_format == "url":
            urls = [row["url"] for row in rows]
            if all(isinstance(url, str) and re.fullmatch(r"https?://[^\s]{1,4096}", url) for url in urls):
                result.update(ok=True, output="\n".join(urls))
            return
        images = [decode_image(row["b64_json"]) for row in rows]
    except (KeyError, IndexError, TypeError, ValueError, RecursionError):
        return
    if len(images) == 1:
        result.update(ok=True, image=images[0])
    else:
        result.update(ok=True, images=images)


def decode_image(encoded):
    image = base64.b64decode(encoded, validate=True)
    if image.startswith(b"\x89PNG\r\n\x1a\n"):
        mime = "image/png"
    elif image.startswith(b"\xff\xd8\xff"):
        mime = "image/jpeg"
    elif image[:4] == b"RIFF" and image[8:12] == b"WEBP":
        mime = "image/webp"
    else:
        raise ValueError("invalid image")
    return {"mime": mime, "base64": encoded}


def video_job(document):
    if not isinstance(document, dict):
        return None
    job_id, status = document.get("id"), document.get("status")
    if (not isinstance(job_id, str) or not re.fullmatch(VIDEO_ID, job_id)
            or not isinstance(status, str) or status not in VIDEO_STATUSES):
        return None
    job = {"id": job_id, "status": status}
    progress = document.get("progress")
    if type(progress) in (int, float) and 0 <= progress <= 100:
        job["progress"] = progress
    error = document.get("error")
    message = error.get("message") if isinstance(error, dict) else error
    if isinstance(message, str):
        job["error"] = message[:1000]
    return job


def serve_video(handler, runtime, job_id, content):
    port = runtime.gateway_port()
    path = f"/v1/videos/{job_id}"
    if not content:
        probe, document = runtime.probe(path, port, timeout=8)
        job = video_job(document)
        if probe["http"] == 200 and job is not None and job["id"] == job_id:
            handler.reply(200, job)
        else:
            status = probe["http"]
            handler.reply(status if status in (404, 410) else 502, {"error": "video_status_unavailable"})
        return

    byte_range = handler.headers.get("Range")
    if byte_range and not re.fullmatch(r"bytes=(?:[0-9]{1,18}-[0-9]{0,18}|-[0-9]{1,18})", byte_range):
        handler.reply(400, {"error": "invalid_range"})
        return
    try:
        upstream = runtime.video_content(path + "/content", port, byte_range)
    except HTTPError as error:
        with error:
            if error.code == 416:
                handler.send_response(416)
                content_range = error.headers.get("Content-Range", "")
                if re.fullmatch(r"bytes \*/[0-9]+", content_range):
                    handler.send_header("Content-Range", content_range)
                handler.end_headers()
            else:
                status = error.code if error.code in (404, 409, 410) else 502
                handler.reply(status, {"error": "video_content_unavailable"})
        return
    except (OSError, ValueError, HTTPException):
        handler.reply(502, {"error": "video_content_unavailable"})
        return
    with upstream:
        if upstream.status not in (200, 206) or upstream.headers.get_content_type() != "video/mp4":
            handler.reply(502, {"error": "invalid_video_content"})
            return
        handler.send_response(upstream.status)
        handler.send_header("Content-Type", "video/mp4")
        for name, pattern in (("Content-Length", r"[0-9]+"),
                              ("Content-Range", r"bytes [0-9]+-[0-9]+/[0-9]+"),
                              ("Accept-Ranges", r"bytes")):
            value = upstream.headers.get(name, "")
            if re.fullmatch(pattern, value):
                handler.send_header(name, value)
        handler.end_headers()
        try:
            while chunk := upstream.read(64 * 1024):
                handler.wfile.write(chunk)
        except (OSError, HTTPException):
            handler.close_connection = True
