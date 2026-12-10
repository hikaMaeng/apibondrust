import unittest
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import Mock

from telemetry import DAY, MINUTE, Telemetry


class TelemetryTests(unittest.TestCase):
    def test_drained_samples_persist_and_aggregate_by_model(self):
        with TemporaryDirectory() as folder:
            db = Path(folder) / "statistics.sqlite3"
            runtime = Mock()
            runtime.admin.return_value = (200, {"records": []})
            telemetry = Telemetry(runtime, db)
            telemetry.stop.set()
            telemetry.start()
            now = (100 * DAY + 15) * MINUTE

            def sample(at=now, status=200, outcome="complete", tokens=None, backend="fixture"):
                return {"model": "public", "backend": backend, "status": status, "outcome": outcome,
                        "completed_at_ms": at, "duration_ms": 2000, "first_byte_ms": 200, "output_tokens": tokens}

            telemetry.ingest([sample(tokens=40), sample(status=429), sample(status=400),
                              sample(outcome="cancelled"), sample(outcome="failed"),
                              sample(at=now - 120 * MINUTE, tokens=20),
                              sample(at=now - DAY * MINUTE, tokens=30)], now)
            telemetry.ingest([sample(tokens=20), sample(backend=None)], now)
            model, = Telemetry(runtime, db).snapshot(now)["models"]
            hour = model["hour"]["summary"]
            self.assertEqual(hour["requests"], 7)
            self.assertEqual(hour["successes"], 3)
            self.assertEqual(hour["failures"], 2)
            self.assertEqual(hour["successRate"], 0.6)
            self.assertEqual(hour["clientErrors"], 1)
            self.assertEqual(hour["cancelled"], 1)
            self.assertEqual(hour["outputRate"], 15)
            self.assertEqual(hour["tokenSamples"], 2)
            self.assertEqual(model["todayOutputTokens"], 60)
            self.assertEqual(model["day"]["summary"]["outputTokens"], 80)
            self.assertEqual(model["history"][-2]["outputTokens"], 50)
            self.assertIsNone(model["hour"]["points"][0]["outputRate"])
            self.assertEqual(model["hour"]["points"][-1]["outputRate"], 15)
            self.assertEqual(model["day"]["points"][-1]["at"], now)
            self.assertEqual(len(model["hour"]["backends"]), 2)
            telemetry.ingest([], now + 31 * DAY * MINUTE)
            with closing(telemetry.connect()) as conn:
                self.assertEqual(conn.execute("SELECT COUNT(*) FROM days").fetchone()[0], 0)
