"""Poll the gateway and keep model statistics on the dashboard host."""

import json
import re
import logging
import sqlite3
from bisect import bisect_left
from collections import Counter, defaultdict
from contextlib import closing
from dataclasses import dataclass, field
from math import ceil
from threading import Event, Thread
from time import time


MINUTE = 60_000
DAY = 1440
BUCKETS = sorted({0, *[round(1.2 ** exponent) for exponent in range(100)]})
LOGGER = logging.getLogger(__name__)


def nonnegative(value):
    return type(value) is int and 0 <= value < 2 ** 53


def percentile(histogram, fraction):
    if not histogram:
        return None
    remaining = ceil(sum(histogram.values()) * fraction)
    for upper, count in sorted(histogram.items()):
        remaining -= count
        if remaining <= 0:
            return upper


@dataclass
class Totals:
    requests: int = 0
    successes: int = 0
    failures: int = 0
    client_errors: int = 0
    cancelled: int = 0
    tokens: int = 0
    token_samples: int = 0
    rated_tokens: int = 0
    rated_ms: int = 0
    first: Counter = field(default_factory=Counter)
    duration: Counter = field(default_factory=Counter)

    def add(self, record):
        self.requests += 1
        status, outcome = record["status"], record["outcome"]
        if outcome == "cancelled":
            self.cancelled += 1
            return
        if outcome == "failed":
            self.failures += 1
            return
        if 400 <= status < 500 and status != 429:
            self.client_errors += 1
            return
        if not 200 <= status < 300:
            self.failures += 1
            return
        self.successes += 1
        duration = record["duration_ms"]
        first = record.get("first_byte_ms")
        for histogram, value in ((self.first, first), (self.duration, duration)):
            if nonnegative(value):
                index = bisect_left(BUCKETS, value)
                histogram[BUCKETS[index] if index < len(BUCKETS) else value] += 1
        tokens = record.get("output_tokens")
        if nonnegative(tokens):
            self.tokens += tokens
            self.token_samples += 1
            if duration:
                self.rated_ms += duration
                self.rated_tokens += tokens

    def merge(self, other):
        for name in ("requests", "successes", "failures", "client_errors", "cancelled",
                     "tokens", "token_samples", "rated_tokens", "rated_ms"):
            setattr(self, name, getattr(self, name) + getattr(other, name))
        self.first.update(other.first)
        self.duration.update(other.duration)

    def summary(self):
        completed = self.successes + self.failures
        return {
            "requests": self.requests, "successes": self.successes, "failures": self.failures,
            "clientErrors": self.client_errors, "cancelled": self.cancelled,
            "successRate": self.successes / completed if completed else None,
            "outputTokens": self.tokens if self.token_samples else None,
            "tokenSamples": self.token_samples,
            "outputRate": 1000 * self.rated_tokens / self.rated_ms if self.rated_ms else None,
            "firstP50": percentile(self.first, 0.5), "firstP90": percentile(self.first, 0.9),
            "durationP50": percentile(self.duration, 0.5), "durationP90": percentile(self.duration, 0.9),
        }

    def encode(self):
        return json.dumps(self.__dict__, separators=(",", ":"))

    @classmethod
    def decode(cls, payload):
        fields = json.loads(payload)
        for name in ("first", "duration"):
            fields[name] = Counter({int(key): count for key, count in fields[name].items()})
        return cls(**fields)


class Telemetry:
    def __init__(self, runtime, path, interval=15):
        self.runtime = runtime
        self.path = path
        self.interval = interval
        self.stop = Event()
        self.last_poll = None
        self.available = False

    def start(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with closing(self.connect()) as db:
            db.executescript("""
                PRAGMA journal_mode=WAL;
                CREATE TABLE IF NOT EXISTS minutes (
                    slot INTEGER, model TEXT, backend TEXT, payload TEXT,
                    PRIMARY KEY (slot, model, backend)
                );
                CREATE TABLE IF NOT EXISTS token_days (
                    slot INTEGER, token_id TEXT, requests INTEGER, successes INTEGER,
                    input_tokens INTEGER, output_tokens INTEGER, input_samples INTEGER, output_samples INTEGER,
                    PRIMARY KEY (slot, token_id)
                );
                CREATE TABLE IF NOT EXISTS days (
                    slot INTEGER, model TEXT, requests INTEGER, successes INTEGER,
                    failures INTEGER, tokens INTEGER, token_samples INTEGER,
                    PRIMARY KEY (slot, model)
                );
            """)
        Thread(target=self.run, name="model-telemetry", daemon=True).start()

    def connect(self):
        return sqlite3.connect(self.path, timeout=2)

    def run(self):
        while not self.stop.is_set():
            try:
                port = self.runtime.gateway_port()
                status, body = self.runtime.admin("/admin/telemetry/drain", port, {})
                records = body.get("records") if isinstance(body, dict) else None
                if status == 200 and isinstance(records, list):
                    now = int(time() * 1000)
                    self.ingest(records, now)
                    self.last_poll = now
                    self.available = True
                else:
                    self.available = False
            except Exception:
                self.available = False
                LOGGER.exception("Model statistics collection failed")
            self.stop.wait(self.interval)

    def ingest(self, records, now):
        current = now // MINUTE
        minutes = defaultdict(Totals)
        days = defaultdict(Totals)
        usage = defaultdict(lambda: [0] * 6)
        for record in records:
            if not isinstance(record, dict) or not all(nonnegative(record.get(key)) for key in ("completed_at_ms", "duration_ms", "status")):
                continue
            model, backend, outcome = record.get("model"), record.get("backend"), record.get("outcome")
            if not isinstance(model, str) or outcome not in ("complete", "failed", "cancelled"):
                continue
            slot = record["completed_at_ms"] // MINUTE
            if not current - 30 * DAY < slot <= current:
                continue
            token_id = record.get("token_id")
            if isinstance(token_id, str) and re.fullmatch("[0-9a-f]{16}", token_id):
                counts = usage[slot // DAY, token_id]
                counts[0] += 1
                if outcome == "complete" and 200 <= record["status"] < 300:
                    counts[1] += 1
                    for index, key in enumerate(("input_tokens", "output_tokens")):
                        if nonnegative(record.get(key)):
                            counts[2 + index] += record[key]
                            counts[4 + index] += 1
            if not model:
                continue
            if slot >= current - DAY + 1:
                minutes[slot, model, backend if isinstance(backend, str) else ""].add(record)
            days[slot // DAY, model].add(record)

        with closing(self.connect()) as db, db:
            db.executemany("""
                INSERT INTO token_days VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT (slot, token_id) DO UPDATE SET
                    requests=requests+excluded.requests, successes=successes+excluded.successes,
                    input_tokens=input_tokens+excluded.input_tokens, output_tokens=output_tokens+excluded.output_tokens,
                    input_samples=input_samples+excluded.input_samples, output_samples=output_samples+excluded.output_samples
            """, ((*key, *counts) for key, counts in usage.items()))
            db.execute("DELETE FROM token_days WHERE slot < ?", (current // DAY - 29,))
            for key, totals in minutes.items():
                previous = db.execute("SELECT payload FROM minutes WHERE slot=? AND model=? AND backend=?", key).fetchone()
                if previous:
                    totals.merge(Totals.decode(previous[0]))
                db.execute("INSERT OR REPLACE INTO minutes VALUES (?, ?, ?, ?)", (*key, totals.encode()))
            db.executemany("""
                INSERT INTO days VALUES (?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT (slot, model) DO UPDATE SET
                    requests=requests+excluded.requests, successes=successes+excluded.successes,
                    failures=failures+excluded.failures, tokens=tokens+excluded.tokens,
                    token_samples=token_samples+excluded.token_samples
            """, ((*key, v.requests, v.successes, v.failures, v.tokens, v.token_samples) for key, v in days.items()))
            db.execute("DELETE FROM minutes WHERE slot < ?", (current - DAY + 1,))
            db.execute("DELETE FROM days WHERE slot < ?", (current // DAY - 29,))

    def token_usage(self, now):
        today = now // MINUTE // DAY
        with closing(self.connect()) as db:
            rows = db.execute("""
                SELECT token_id, SUM(requests), SUM(successes), SUM(input_tokens), SUM(output_tokens),
                       SUM(input_samples), SUM(output_samples)
                FROM token_days WHERE slot BETWEEN ? AND ? GROUP BY token_id ORDER BY SUM(requests) DESC
            """, (today - 29, today))
            return {"available": self.available, "lastPoll": self.last_poll,
                    "tokens": [{"id": key, "requests": count, "successes": ok,
                                "input": inputs if seen_in else None, "output": outputs if seen_out else None,
                                "inputSamples": seen_in, "outputSamples": seen_out}
                               for key, count, ok, inputs, outputs, seen_in, seen_out in rows]}

    def snapshot(self, now):
        current = now // MINUTE
        today = current // DAY
        day_rows = defaultdict(dict)
        day_counts = defaultdict(lambda: [0, 0])
        minute_rows = defaultdict(list)
        with closing(self.connect()) as db:
            for slot, model, requests, successes, failures, tokens, samples in db.execute(
                "SELECT * FROM days WHERE slot BETWEEN ? AND ?", (today - 29, today)
            ):
                rated = successes + failures
                day_rows[model][slot] = {"at": slot * DAY * MINUTE, "requests": requests,
                                         "successRate": successes / rated if rated else None,
                                         "outputTokens": tokens if samples else None}
                day_counts[model][0] += successes
                day_counts[model][1] += rated
            for slot, model, backend, payload in db.execute(
                "SELECT slot, model, backend, payload FROM minutes WHERE slot BETWEEN ? AND ?", (current - DAY + 1, current)
            ):
                minute_rows[model].append((slot, backend, Totals.decode(payload)))
        models = []
        for model in sorted(day_rows.keys() | minute_rows.keys()):
            history = day_rows[model]
            rows = minute_rows[model]
            successes, rated = day_counts[model]
            models.append({
                "model": model,
                "todayOutputTokens": history.get(today, {}).get("outputTokens"),
                "historySuccessRate": successes / rated if rated else None,
                "hour": window(rows, current, 60, 1),
                "day": window(rows, current, DAY, 60),
                "history": [history.get(slot, {"at": slot * DAY * MINUTE, "requests": 0, "successRate": None})
                            for slot in range(today - 29, today + 1)],
            })
        return {"available": self.available, "lastPoll": self.last_poll, "models": models}


def window(rows, current, minutes, width):
    start = current - minutes + 1
    slots = defaultdict(Totals)
    backends = defaultdict(Totals)
    total = Totals()
    for slot, backend, stats in rows:
        if slot >= start:
            slots[(slot - start) // width].merge(stats)
            backends[backend].merge(stats)
            total.merge(stats)
    points = []
    for index in range(minutes // width):
        totals = slots.get(index)
        points.append({"at": (start + (index + 1) * width - 1) * MINUTE,
                       "firstP50": percentile(totals.first, 0.5) if totals else None,
                       "outputRate": 1000 * totals.rated_tokens / totals.rated_ms if totals and totals.rated_ms else None})
    return {"summary": total.summary(), "points": points,
            "backends": [{"backend": name or None, **stats.summary()} for name, stats in sorted(backends.items())]}
