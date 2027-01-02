import unittest
from unittest.mock import Mock

from bridge import Bridge
from runtime import Runtime

APPLE = "apple-image-playground"
MAC = "mac-noobai-xl"
STUDIO = "unsloth-pony-v6-xl-q8"


class ImageTest(unittest.TestCase):
    def setUp(self):
        self.runtime = Mock()
        self.runtime.probe.return_value = ({"http": 200}, {"data": [
            {"id": alias, "apibond": {"apis": ["images"]}} for alias in [APPLE, MAC, STUDIO, "other"]]})
        self.runtime.routing_status.return_value = {"modelRoutes": {}}
        self.runtime.models.return_value = Runtime.models(self.runtime, 12345)
        self.bridge = Bridge(self.runtime, "t" * 43)

    def check(self, model, options):
        return self.bridge.test({"kind": "images", "model": model, "input": "  clouds  ", "options": options})[0]

    def test_profiles_and_payloads(self):
        profiles = self.runtime.models.return_value["imageOptions"]
        self.assertEqual(set(profiles), {APPLE, MAC, STUDIO})
        self.assertIn("sketch", profiles[APPLE]["styles"])
        self.assertEqual(profiles[MAC]["maxSeed"], "9223372036854775807")
        self.assertEqual(profiles[STUDIO]["maxImages"], 10)
        for model, fields in [
            (APPLE, {"style": "illustration", "n": 4}),
            (MAC, {"steps": 24, "size": "896x896", "seed": "9223372036854775807",
                   "negative_prompt": "text", "cfg_scale": 0, "sampler": "dpm++2m"}),
            (STUDIO, {"size": "2048x2048", "guidance": 2.5, "n": 10, "seed": "0", "negative_prompt": "",
                      "output_format": "webp", "output_compression": 0, "loras": [{"id": "A", "weight": 0}]}),
            (STUDIO, {"response_format": "url", "loras": [], "user": "test"}),
            ("other", {}),
        ]:
            with self.subTest(model=model, fields=fields):
                self.assertEqual(self.check(model, fields), 200)
                expected = {"model": model, "prompt": "clouds", "response_format": "b64_json", **fields}
                if "seed" in fields:
                    expected["seed"] = int(fields["seed"])
                self.runtime.service_check.assert_called_with(self.runtime.gateway_port(), "images", model,
                                                             ("/v1/images/generations", expected, {}))

    def test_invalid_values_stop_before_inference(self):
        for model, cases in [
            (APPLE, [{"n": True}, {"n": 5}, {"style": "oil"}, {"steps": 2}, {"model": MAC}]),
            (MAC, [{"n": 2}, {"steps": 1.5}, {"cfg_scale": 31}, {"seed": str(2**63)}, {"sampler": "other"},
                   {"guidance": 3}, {"size": "2048x2048"}, {"size": "255x512"}, {"size": "257x512"}]),
            (STUDIO, [{"loras": [{"id": "a"}] * 2}, {"loras": [{"id": "x", "weight": -1}]},
                      {"loras": [{"id": "x", "path": "file"}]}, {"loras": [None]}, {"output_compression": 50},
                      {"seed": str(2**53 - 1), "n": 2}, {"output_format": "jpeg", "response_format": "url"},
                      {"cfg_scale": 2}, {"guidance": float("nan")}, {"stream": True}, {"path": "/status"}, None]),
            ("other", [{"n": 2}]),
        ]:
            for options in cases:
                with self.subTest(model=model, options=options):
                    self.assertEqual(self.check(model, options), 400)
        self.assertEqual(self.bridge.test({"kind": "videos", "model": MAC, "input": "x", "options": {}})[0], 400)
        self.runtime.service_check.assert_not_called()
