import io
import json
import unittest
from email.message import Message
from threading import Event
from time import monotonic, sleep

from bridge import Bridge
from runtime import read_stream
from service_checks import run_check


class Fixture:
    def __init__(self):
        self.release = Event()
        self.calls = []

    def status(self):
        return []

    def restart(self):
        self.calls.append("restart")
        self.release.wait(2)
        return "drain_timeout"

    def gateway_port(self):
        return 18180

    def health(self, _port):
        return {"http": 200, "ms": 2, "observed": 1}

    def routing_status(self, _port):
        return {"requests": {"active": 1, "queued": 4},
                "modelRoutes": {"state": "verified", "models": []}}

    def models(self, _port):
        return {"http": 200, "ms": 3, "ids": ["chat", "embeddings"], "chatIds": ["chat"],
                "apiIds": {"embeddings": ["embeddings"], "transcriptions": ["asr"],
                           "images": ["image"], "videos": ["video"]}}

    def chat(self, _port, model, prompt, stream):
        self.calls.append((model, prompt, stream))
        return {"kind": "chat", "http": 200, "done": True}

    def service_check(self, _port, kind, model, request):
        self.calls.append((kind, model, request))
        return {"kind": kind, "http": 200, "ok": True}


class BridgeTest(unittest.TestCase):
    def setUp(self):
        self.fixture = Fixture()
        self.bridge = Bridge(self.fixture, "t" * 43)

    def test_only_chat_models_and_bounded_input(self):
        test = {"kind": "chat", "model": "chat", "prompt": "hello", "stream": True}
        self.assertEqual(self.bridge.test(dict(test, prompt="x" * 1201))[0], 400)
        self.assertEqual(self.bridge.test(dict(test, model="embeddings")), (400, {"error": "unknown_model"}))
        self.assertEqual(self.bridge.test(test)[0], 200)
        self.assertEqual(self.fixture.calls, [("chat", "hello", True)])

    def test_connectivity_never_calls_inference(self):
        code, result = self.bridge.test({"kind": "connectivity"})
        self.assertEqual(code, 200)
        self.assertEqual(result["models"]["ids"], ["chat", "embeddings"])
        self.assertEqual(self.fixture.calls, [])

    def test_embedding_model_is_checked_against_the_endpoint(self):
        test = {"kind": "embeddings", "model": "embeddings", "input": "hello"}
        self.assertEqual(self.bridge.test(dict(test, model="chat")), (400, {"error": "unknown_model"}))
        self.assertEqual(self.bridge.test(dict(test, path="/status"))[0], 400)
        self.assertEqual(self.bridge.test(test)[0], 200)
        self.assertEqual(self.fixture.calls, [
            ("embeddings", "embeddings", ("/v1/embeddings", {"model": "embeddings", "input": "hello"}, {}))
        ])

    def test_transcription_decodes_audio_and_sends_multipart(self):
        test = {"kind": "transcriptions", "model": "asr", "fileName": 'foo"\r\n.wav', "audio": "UklGRg=="}
        self.assertEqual(self.bridge.test(dict(test, audio="!!!!"))[0], 400)
        self.assertEqual(self.bridge.test(test)[0], 200)
        kind, model, (path, data, headers) = self.fixture.calls[0]
        self.assertEqual((kind, model, path), ("transcriptions", "asr", "/v1/audio/transcriptions"))
        self.assertIn("multipart/form-data; boundary=apibond-", headers["Content-Type"])
        self.assertIn(b'name="model"\r\n\r\nasr', data)
        self.assertIn(b'filename="sample.wav"', data)
        self.assertIn(b"\r\n\r\nRIFF\r\n", data)

    def test_media_models_and_generation_payloads(self):
        for kind, model, path, extra in (
                ("images", "image", "/v1/images/generations", {"response_format": "b64_json"}),
                ("videos", "video", "/v1/videos", {})):
            with self.subTest(kind=kind):
                body = {"kind": kind, "model": model, "input": "  blue clouds  "}
                self.assertEqual(self.bridge.test(dict(body, model="chat")), (400, {"error": "unknown_model"}))
                self.assertEqual(self.bridge.test(body)[0], 200)
                self.assertEqual(self.fixture.calls[-1], (kind, model, (
                    path, {"model": model, "prompt": "blue clouds", **extra}, {})))

    def test_restart_is_serialized_and_preserves_drain_failure(self):
        self.assertEqual(self.bridge.restart()[0], 202)
        self.assertEqual(self.bridge.restart()[0], 409)
        self.assertEqual(self.bridge.status()["restart"]["state"], "running")
        self.assertEqual(self.bridge.test({"kind": "chat", "model": "chat", "prompt": "hello", "stream": False})[0], 409)
        self.fixture.release.set()
        deadline = monotonic() + 2
        while self.bridge.status()["restart"]["state"] == "running" and monotonic() < deadline:
            sleep(.01)
        self.assertEqual(self.bridge.status()["restart"], {"state": "failed", "error": "drain_timeout"})
        self.assertEqual(self.fixture.calls, ["restart"])


class StreamTest(unittest.TestCase):
    def test_reads_crlf_comments_and_done(self):
        upstream = b': keep-alive\r\n\r\ndata: {"choices":[{"delta":{"content":"ok"}}]}\r\n\r\ndata: [DONE]\r\n\r\n'
        self.assertEqual(read_stream(io.BytesIO(upstream)), ("ok", 1, True))

    def test_disconnected_stream_is_incomplete(self):
        upstream = b'data: {"choices":[{"delta":{"content":"partial"}}]}\n\n'
        self.assertEqual(read_stream(io.BytesIO(upstream)), ("partial", 1, False))


class MediaResultTest(unittest.TestCase):
    def read_result(self, kind, status, document, data=None):
        response = io.BytesIO(json.dumps(document).encode())
        response.status = status
        response.headers = Message()
        response.headers["Content-Type"] = "application/json"
        return run_check(lambda *_args, **_kwargs: response, 18180, kind, "model", ("/path", data or {}, {}))

    def test_image_batch_and_url_results(self):
        rows = [{"b64_json": "iVBORw0KGgo="}, {"b64_json": "/9j/"}]
        result = self.read_result("images", 200, {"data": rows})
        self.assertEqual([image["mime"] for image in result["images"]], ["image/png", "image/jpeg"])
        self.assertNotIn("image", result)
        self.assertFalse(self.read_result("images", 200, {"data": rows + [{}]})["ok"])
        request = {"response_format": "url"}
        url = "https://example.com/image.png"
        self.assertEqual(self.read_result("images", 200, {"data": [{"url": url}]}, request)["output"], url)
        self.assertFalse(self.read_result("images", 200, {"data": [{"url": "file:///x"}]}, request)["ok"])

    def test_image_data_is_separate_from_text_output(self):
        encoded = "iVBORw0KGgo="
        result = self.read_result("images", 200, {"data": [{"b64_json": encoded}]})
        self.assertTrue(result["ok"])
        self.assertEqual(result["image"], {"mime": "image/png", "base64": encoded})
        self.assertEqual(result["output"], "")
        self.assertFalse(self.read_result("images", 200, {"data": [{"b64_json": "aHRtbA=="}]})["ok"])

    def test_video_acceptance_requires_a_valid_job(self):
        job = {"id": "video_01", "status": "queued", "progress": 0}
        result = self.read_result("videos", 202, job)
        self.assertTrue(result["ok"])
        self.assertEqual(result["video"], job)
        self.assertFalse(self.read_result("videos", 202, dict(job, id="../status"))["ok"])


if __name__ == "__main__":
    unittest.main()
