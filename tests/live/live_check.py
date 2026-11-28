"""Live check of apibondrust on :18180 against the real upstream (stdlib only).

    python tests/live/live_check.py <report-dir>
"""
import hashlib
import json
import pathlib
import sys
import time
import urllib.request
import uuid

BASE = "http://127.0.0.1:18180"
ROOT = pathlib.Path(__file__).resolve().parents[2]


def call(method, path, body=None, headers=None, stream=False, timeout=180):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(BASE + path, data=data, method=method)
    req.add_header("content-type", "application/json")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    t0 = time.perf_counter()
    try:
        resp = urllib.request.urlopen(req, timeout=timeout)
    except urllib.error.HTTPError as e:
        return {"status": e.code, "error": e.read().decode(errors="replace")[:400], "ms": round((time.perf_counter() - t0) * 1000)}
    head = {k.lower(): v for k, v in resp.headers.items()}
    if stream:
        events, first = [], None
        for raw in resp:
            line = raw.decode(errors="replace").strip()
            if line.startswith("data:"):
                if first is None:
                    first = round((time.perf_counter() - t0) * 1000)
                events.append(line[5:].strip())
        out = {"status": resp.status, "events": len(events), "first_event_ms": first, "last": events[-1][:120] if events else None, "body_events": events}
    else:
        text = resp.read().decode(errors="replace")
        try:
            out = {"status": resp.status, "json": json.loads(text)}
        except ValueError:
            out = {"status": resp.status, "text": text[:400]}
    out["backend"] = head.get("x-apibond-backend")
    out["session"] = head.get("x-apibond-session-id")
    out["ms"] = round((time.perf_counter() - t0) * 1000)
    return out


def chat_body(text, stream=False):
    return {"model": "qwen36-35b", "messages": [{"role": "user", "content": text}], "max_tokens": 64, "stream": stream}


def sse_text(events):
    parts = []
    for e in events:
        if e == "[DONE]":
            continue
        try:
            j = json.loads(e)
        except ValueError:
            continue
        for c in j.get("choices", []):
            d = c.get("delta", {})
            parts.append((d.get("content") or "") + (d.get("reasoning_content") or ""))
        if j.get("type") == "content_block_delta":
            d = j.get("delta", {})
            parts.append(d.get("text") or d.get("thinking") or "")
    return "".join(parts)


def main():
    out_dir = pathlib.Path(sys.argv[1])
    out_dir.mkdir(parents=True, exist_ok=True)
    results = []

    def record(name, ok, detail):
        results.append({"check": name, "ok": bool(ok), **detail})
        print(f"{'ok  ' if ok else 'FAIL'} {name} {json.dumps({k: v for k, v in detail.items() if k != 'raw'}, ensure_ascii=False)[:300]}")

    # 1. chat, eight sessions: both backends serve qwen36-35b, model names come back from the upstream
    seen = {}
    for i in range(8):
        sid = f"live-{uuid.uuid4()}"
        r = call("POST", "/v1/chat/completions", chat_body("한 단어로만 답해: 1+1은?"), {"x-apibond-session-id": sid})
        j = r.get("json", {})
        seen.setdefault(r.get("backend"), []).append(j.get("model"))
        record(f"chat session {i + 1}", r["status"] == 200 and j.get("model") in ("qwen36-35b:dell", "qwen36-35b:tuf"),
               {"status": r["status"], "backend": r.get("backend"), "upstream_model": j.get("model"), "ms": r["ms"],
                "finish": (j.get("choices") or [{}])[0].get("finish_reason"), "error": r.get("error")})
    pairs = {b: sorted(set(m)) for b, m in seen.items()}
    record("chat uses both backends with the mapped models",
           pairs.get("qwen-dell") == ["qwen36-35b:dell"] and pairs.get("qwen-tuf") == ["qwen36-35b:tuf"], {"backend_to_model": pairs})

    # 2. session affinity: same session id three times -> one backend
    sid = f"live-affinity-{uuid.uuid4()}"
    bks = [call("POST", "/v1/chat/completions", chat_body(f"숫자 {n}을 그대로 말해"), {"x-apibond-session-id": sid}).get("backend") for n in range(3)]
    record("session affinity", len(set(bks)) == 1 and bks[0] is not None, {"backends": bks})

    # 3. streaming chat
    r = call("POST", "/v1/chat/completions", chat_body("셋까지 세어 줘", stream=True), {"x-apibond-session-id": f"live-{uuid.uuid4()}"}, stream=True)
    record("chat streaming", r["status"] == 200 and r["events"] > 2 and r["last"] == "[DONE]",
           {"status": r["status"], "backend": r.get("backend"), "events": r["events"], "first_event_ms": r["first_event_ms"], "ms": r["ms"],
            "text_chars": len(sse_text(r["body_events"]))})

    # 4. anthropic messages, plain and streaming
    ab = {"model": "qwen36-35b", "max_tokens": 64, "messages": [{"role": "user", "content": "한 단어로 인사해"}]}
    r = call("POST", "/v1/messages", ab, {"anthropic-version": "2023-06-01", "x-apibond-session-id": f"live-{uuid.uuid4()}"})
    j = r.get("json", {})
    record("anthropic messages", r["status"] == 200 and j.get("type") == "message",
           {"status": r["status"], "backend": r.get("backend"), "upstream_model": j.get("model"), "stop": j.get("stop_reason"), "ms": r["ms"], "error": r.get("error")})
    r = call("POST", "/v1/messages", {**ab, "stream": True}, {"anthropic-version": "2023-06-01", "x-apibond-session-id": f"live-{uuid.uuid4()}"}, stream=True)
    record("anthropic messages streaming", r["status"] == 200 and r["events"] > 2,
           {"status": r["status"], "backend": r.get("backend"), "events": r["events"], "first_event_ms": r["first_event_ms"], "ms": r["ms"]})

    # 5. responses
    r = call("POST", "/v1/responses", {"model": "qwen36-35b", "input": "한 단어로 답해: 하늘 색은?", "max_output_tokens": 64},
             {"x-apibond-session-id": f"live-{uuid.uuid4()}"})
    j = r.get("json", {})
    record("responses", r["status"] == 200 and j.get("object") == "response",
           {"status": r["status"], "backend": r.get("backend"), "upstream_model": j.get("model"), "resp_status": j.get("status"), "ms": r["ms"], "error": r.get("error")})

    # 6. embeddings: one string and a batch of three
    r = call("POST", "/v1/embeddings", {"model": "embeddinggemma2:mp", "input": "ruvent 이벤트 서버"})
    j = r.get("json", {})
    d = j.get("data") or []
    record("embeddings single", r["status"] == 200 and len(d) == 1 and len(d[0].get("embedding", [])) > 0,
           {"status": r["status"], "backend": r.get("backend"), "upstream_model": j.get("model"), "vectors": len(d),
            "dims": len(d[0].get("embedding", [])) if d else 0, "ms": r["ms"], "error": r.get("error")})
    r = call("POST", "/v1/embeddings", {"model": "embeddinggemma2:mp", "input": ["가", "나", "다"]})
    j = r.get("json", {})
    d = j.get("data") or []
    record("embeddings batch of 3", r["status"] == 200 and [x.get("index") for x in d] == [0, 1, 2],
           {"status": r["status"], "backend": r.get("backend"), "vectors": len(d), "indexes": [x.get("index") for x in d], "ms": r["ms"]})

    # 7. routing guards: chat model on embeddings and an unknown model are refused
    r = call("POST", "/v1/embeddings", {"model": "qwen36-35b", "input": "x"})
    record("embeddings refuses a chat-only model", r["status"] >= 400, {"status": r["status"], "error": r.get("error", "")[:160]})
    r = call("POST", "/v1/chat/completions", {**chat_body("x"), "model": "no-such-model"})
    record("unknown model refused", r["status"] >= 400, {"status": r["status"], "error": r.get("error", "")[:160]})

    status = call("GET", "/status").get("json")
    bins = {}
    for name, path in (("ruvent-server", ROOT.parent / "ruvent/target/release/ruvent-server.exe"),
                       ("apibond-gateway", ROOT / "target/release/apibond-gateway.exe"),
                       ("apibond-worker", ROOT / "target/release/apibond-worker.exe")):
        bins[name] = hashlib.sha256(path.read_bytes()).hexdigest()
    cfg = json.loads((ROOT / "work/live/apibond.json").read_text(encoding="utf-8"))
    report = {"base": BASE, "binaries_sha256": bins, "config": cfg, "status_after": status, "results": results,
              "passed": sum(r["ok"] for r in results), "total": len(results)}
    (out_dir / "live.json").write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"live status={'ok' if report['passed'] == report['total'] else 'fail'} passed={report['passed']} total={report['total']}")
    return 0 if report["passed"] == report["total"] else 1


if __name__ == "__main__":
    sys.exit(main())
