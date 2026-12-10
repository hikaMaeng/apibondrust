import unittest
from unittest.mock import Mock

from classifier_inventory import inventory


class InventoryTest(unittest.TestCase):
    def test_deduplicates_origins_and_distinguishes_instance_mapping(self):
        catalogs = {
            "http://a.local:1234": [
                {"type": "decision", "key": "family", "loaded_instances": [{"id": "first"}, {"id": "second"}]},
                {"type": "decision", "key": "old", "loaded_instances": []},
                {"type": "llm", "key": "chat", "loaded_instances": [{"id": "chat"}]}
            ],
            "http://b.local": [{"type": "decision", "key": "family", "loaded_instances": [{"id": "first"}]}],
        }
        fetch = Mock(side_effect=catalogs.get)
        result = inventory({
            "backends": {"a": {"base_url": "http://a.local:1234/v1"}, "a2": {"base_url": "http://a.local:1234/v1"},
                         "b": {"base_url": "http://b.local:80/family"}},
            "decisions": {"base_url": "http://a.local:1234", "model": "second"},
            "routing": {"auto": {"lm_studio": {"base_url": "http://b.local", "model": "first"}}}
        }, fetch)
        self.assertEqual(fetch.call_count, 2)
        self.assertEqual([(row["source"], row["model"], row["load"], row["direct"], row["automatic"])
                          for row in result["models"]], [
            ("http://a.local:1234", "first", "loaded", False, False),
            ("http://b.local", "first", "loaded", False, True),
            ("http://a.local:1234", "second", "loaded", True, False),
            ("http://a.local:1234", "old", "unloaded", False, False),
        ])

    def test_keeps_configured_mapping_when_upstream_catalog_cannot_be_read(self):
        result = inventory({"decisions": {"base_url": "https://mcp.local", "model": "model"},
                            "routing": {"auto": {"mode": "enforce"}}}, lambda _origin: None)
        self.assertEqual(result["models"], [{"source": "https://mcp.local", "model": "model",
                                             "load": "unknown", "direct": True, "automatic": True}])
        self.assertEqual(result["sources"], [{"source": "https://mcp.local", "available": False}])
