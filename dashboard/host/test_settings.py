from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from types import SimpleNamespace

from settings import Settings, SettingsError, encode, model_candidate
from tool_profiles import parse_profile, profile_files, public_profiles


class SettingsTest(unittest.TestCase):
    def test_rename_updates_model_references_and_keeps_other_configuration(self):
        before = {"models": {"old": {}, "other": {}}, "backends": {}, "events": {"servers": ["fixture"]},
                  "routing": {"default_models": {"openai": "old", "embeddings": "other"},
                              "auto": {"baseline_model": "old", "economy_model": "other"}}}
        after, moves = model_candidate(before, {
            "models": {"new": {}, "other": {}}, "backends": {}, "renames": {"old": "new"}
        })
        self.assertEqual(moves, {"old": "new"})
        self.assertEqual(after["routing"]["default_models"]["openai"], "new")
        self.assertEqual(after["routing"]["auto"]["baseline_model"], "new")
        self.assertEqual(after["events"], before["events"])
        self.assertEqual(before["routing"]["auto"]["baseline_model"], "old")

    def test_profile_rename_handles_windows_names_and_blocks_unowned_files(self):
        self.assertTrue(profile_files(["model:id"])["model:id"].startswith("%"))
        self.assertTrue(profile_files(["apibond"])["apibond"].startswith("%"))
        self.assertTrue(profile_files(["NODE", "node"])["node"].startswith("%"))
        with TemporaryDirectory() as tmp:
            directory = Path(tmp)
            settings = Settings(SimpleNamespace(live_dir=directory))
            profile = b'{"mcpServers":{}}'
            (directory / "old.json").write_bytes(profile)
            changes = settings.profile_changes({"old": {}}, {"next": {}}, {"old": "next"})
            self.assertEqual(changes, {directory / "old.json": (profile, None),
                                       directory / "next.json": (None, profile)})
            (directory / "next.json").write_bytes(profile)
            with self.assertRaisesRegex(SettingsError, "profile_conflict"):
                settings.profile_changes({"old": {}}, {"next": {}}, {"old": "next"})

    def test_public_tool_views_exclude_query_tokens_args_and_headers(self):
        with TemporaryDirectory() as tmp:
            directory = Path(tmp)
            (directory / "apibond.json").write_bytes(encode({"models": {"m": {}, "missing": {}}}))
            (directory / "m.json").write_bytes(encode({"mcpServers": {
                "http": {"url": "https://tools.local/rpc?token=SECRET", "headers": {"Authorization": "SECRET"}},
                "local": {"command": r"C:\mcp\server.exe", "args": ["SECRET"], "env": {"TOKEN": "SECRET"}},
                "later": {"disabled": True}
            }}))
            data = public_profiles(directory)
            self.assertNotIn("SECRET", str(data))
            servers = data["profiles"][0]["servers"]
            self.assertEqual([server["target"] for server in servers], ["https://tools.local", None, "server.exe"])
            self.assertEqual(data["profiles"][1]["state"], "missing")

    def test_invalid_enabled_profile_rejected(self):
        with self.assertRaises(ValueError):
            parse_profile(encode({"mcpServers": {"bad": {"url": "https://mcp.example", "command": "example"}}}))
