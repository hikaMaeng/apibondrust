"""Build and read the dashboard's fixed set of gateway tests."""

import base64
import json
import mimetypes
import re
from http.client import HTTPException
from time import monotonic
from urllib.error import HTTPError
from uuid import uuid4

from media_checks import read_image, video_job
from image_options import image_options


MAX_AUDIO = 25_000_000
MAX_AUDIO_BASE64 = 4 * ((MAX_AUDIO + 2) // 3)
MAX_SPEECH = 8 * 1024 * 1024
MAX_TEXT = 512 * 1024
ANTHROPIC_HEADERS = {"anthropic-version": "2023-06-01"}
TESTS = {
    "responses": ("/v1/responses", {"model", "input"}),
    "messages": ("/v1/messages", {"model", "input"}),
    "embeddings": ("/v1/embeddings", {"model", "input"}),
    "systemone": ("/v1/systemone", {"model", "input", "question"}),
    "decisions": ("/v1/decisions", {"model", "input", "question"}),
    "speech": ("/v1/audio/speech", {"model", "input", "voice"}),
    "transcriptions": ("/v1/audio/transcriptions", {"model", "fileName", "audio"}),
    "images": ("/v1/images/generations", {"model", "input"}),
    "videos": ("/v1/videos", {"model", "input"}),
    "voices": ("/v1/audio/voices", set()),
}
FIELD_LIMITS = {"model": 200, "input": 1200, "question": 500, "voice": 200,
                "fileName": 255, "audio": MAX_AUDIO_BASE64}


def prepare_test(body):
    kind = body.get("kind")
    if not isinstance(kind, str) or kind not in TESTS:
        raise ValueError("unknown test")
    path, fields = TESTS[kind]
    if kind == "images" and "options" in body:
        body = body.copy()
        options = body.pop("options")
    else:
        options = {}
    if set(body) != {"kind", *fields} or any(
        not isinstance(body[key], str) or not 0 < len(body[key]) <= FIELD_LIMITS[key] or not body[key].strip()
        for key in fields
    ):
        raise ValueError("invalid test fields")

    headers = {}
    model = body.get("model")
    data = {"model": model}
    if kind == "voices":
        data = None
    elif kind == "transcriptions":
        audio = base64.b64decode(body["audio"], validate=True)
        if not 0 < len(audio) <= MAX_AUDIO:
            raise ValueError("invalid audio size")
        suffix = re.search(r"\.[a-zA-Z0-9]{1,10}$", body["fileName"])
        name = "sample" + (suffix[0].lower() if suffix else "")
        media_type = mimetypes.guess_type(name)[0] or "application/octet-stream"
        boundary = f"apibond-{uuid4().hex}"
        fields = (
            f'--{boundary}\r\nContent-Disposition: form-data; name="model"\r\n\r\n{model}\r\n'
            f'--{boundary}\r\nContent-Disposition: form-data; name="response_format"\r\n\r\njson\r\n'
            f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="{name}"\r\n'
            f"Content-Type: {media_type}\r\n\r\n"
        )
        data = fields.encode("utf-8") + audio + f"\r\n--{boundary}--\r\n".encode("ascii")
        headers["Content-Type"] = f"multipart/form-data; boundary={boundary}"
    else:
        content = body["input"].strip()
        if kind == "messages":
            data.update(messages=[{"role": "user", "content": content}], max_tokens=160)
            headers.update(ANTHROPIC_HEADERS)
        elif kind == "systemone":
            data.update(state=content, questions={"test": {"type": "noul", "instructions": body["question"].strip()}})
        elif kind == "decisions":
            data.update(input=content, questions=[{"type": "predicate", "name": "test", "instructions": body["question"].strip()}])
        elif kind in ("images", "videos"):
            data["prompt"] = content
            if kind == "images":
                data.update(image_options(model, options))
        else:
            data["input"] = content
            if kind == "responses":
                data["max_output_tokens"] = 160
            elif kind == "speech":
                data.update(voice=body["voice"].strip(), response_format="wav")
    return path, data, headers


def run_check(open_gateway, port, kind, model, request):
    path, data, headers = request
    start = monotonic()
    timeout = 300 if kind in ("images", "videos") else 120 if kind in ("speech", "transcriptions") else 45
    result = {"kind": kind, "model": model, "http": None, "ok": False,
              "output": "", "truncated": False, "audio": None, "timedOut": False}
    try:
        try:
            response = open_gateway(path, port, data, timeout=timeout, headers=headers)
        except HTTPError as error:
            response = error
        with response:
            result["http"] = response.status
            ok = 200 <= response.status < 300
            mime = response.headers.get_content_type()
            if ok and kind == "images":
                read_image(response, result, data.get("response_format", "b64_json"))
            elif ok and kind == "speech" and mime in ("audio/wav", "audio/x-wav", "audio/wave", "application/octet-stream"):
                raw = response.read(MAX_SPEECH + 1)
                result["truncated"] = len(raw) > MAX_SPEECH
                if not result["truncated"] and raw[:4] in (b"RIFF", b"RF64") and raw[8:12] == b"WAVE":
                    result.update(ok=True, audio=base64.b64encode(raw).decode("ascii"))
            else:
                raw = response.read(MAX_TEXT + 1)
                output = raw[:MAX_TEXT].decode("utf-8", errors="replace")
                valid_json = False
                document = None
                if len(raw) <= MAX_TEXT:
                    try:
                        document = json.loads(output)
                        output = json.dumps(document, ensure_ascii=False, indent=2)
                        valid_json = isinstance(document, (dict, list))
                    except (ValueError, RecursionError):
                        pass
                if ok and kind == "videos" and (job := video_job(document)):
                    result.update(ok=True, video=job)
                else:
                    result.update(ok=ok and kind not in ("speech", "images", "videos") and (valid_json or (
                        len(raw) > MAX_TEXT and mime == "application/json"
                    )), output=output[:8000], truncated=len(output) > 8000 or len(raw) > MAX_TEXT)
    except TimeoutError:
        result["timedOut"] = True
    except (OSError, ValueError, HTTPException):
        pass
    return {**result, "ms": round((monotonic() - start) * 1000)}
