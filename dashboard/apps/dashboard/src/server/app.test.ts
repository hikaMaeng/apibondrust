import assert from "node:assert/strict";
import test from "node:test";
import request from "supertest";
import { createServer } from "node:http";
import { once } from "node:events";
import express from "express";
import { createApp, dashboardEntry } from "./app.js";
import { nativeRoutes } from "./native/index.js";
import type { RequestHandler } from "express";

const authenticated: RequestHandler = (_req, _res, next) => next();

test("dashboard version follows the entry script under both published paths", () => {
  for (const prefix of ["/", "/admin/"]) {
    assert.equal(dashboardEntry(`<script type="module" crossorigin src="${prefix}assets/index-h_3-a.js"></script>`),
      "index-h_3-a.js");
  }
  assert.equal(dashboardEntry('<script type="module" src="/main.tsx"></script>'), undefined);
});

test("only successful status responses carry the dashboard version", async () => {
  const upstream = createServer((_request, response) => {
    response.writeHead(code, { "Content-Type": "application/json", Connection: "close" });
    response.end(JSON.stringify({ models: ["triposr-onnx"] }));
  }).listen(0, "127.0.0.1");
  let code = 200;
  try {
    await once(upstream, "listening");
    const address = upstream.address();
    assert(address && typeof address !== "string");
    const bridge = { url: new URL(`http://127.0.0.1:${address.port}`), token: "m".repeat(43) };
    const app = request(express().use(nativeRoutes(bridge, authenticated, "index-next.js")));
    const payload = { models: ["triposr-onnx"] };
    await app.get("/status").expect(200, { ...payload, dashboardEntry: "index-next.js" });
    await app.get("/models").expect(200, payload);
    code = 503;
    await app.get("/status").expect(503, payload);
  } finally {
    upstream.close();
  }
});

test("GET /health returns dashboard health", async () => {
  const response = await request(createApp(authenticated)).get("/health").expect(200);

  assert.deepEqual(response.body, {
    status: "ok",
    service: "dashboard"
  });
});

test("GET /api/health returns dashboard health", async () => {
  const response = await request(createApp(authenticated)).get("/api/health").expect(200);

  assert.deepEqual(response.body, {
    status: "ok",
    service: "dashboard"
  });
});

test("native control rejects foreign origins, spoofed hosts and non-JSON requests", async () => {
  const app = request(createApp(authenticated));
  const endpoint = "/api/native/restart";
  await app.post(endpoint).send({}).expect(403);
  await app.post(endpoint).set("Origin", "https://unrelated.test").send({}).expect(403);
  await app.post(endpoint).set("Host", "fake.test").set("Origin", "http://fake.test").send({}).expect(403);
  await app.post(endpoint).set("Host", "localhost").set("Origin", "http://localhost").send("text").expect(403);
});

test("missing native bridge leaves dashboard health available", async () => {
  const app = request(createApp(authenticated));
  const status = await app.get("/api/native/status").expect(503);
  assert.equal(status.body.error, "bridge_unconfigured");
  await app.get("/api/health").expect(200);
});

test("same-origin actions use only the configured, authenticated bridge routes", async () => {
  const token = "a".repeat(43);
  const upstream = createServer((incoming, outgoing) => {
    outgoing.writeHead(202, { "content-type": "application/json", "connection": "close" });
    outgoing.end(JSON.stringify({ authorization: incoming.headers.authorization, route: incoming.url,
      method: incoming.method }));
  }).listen(0, "127.0.0.1");
  try {
    await once(upstream, "listening");
    const address = upstream.address();
    assert(address && typeof address !== "string");
    const bridge = { url: new URL(`http://127.0.0.1:${address.port}`), token };
    const app = request(createApp(authenticated, bridge));
    const result = await app.post("/api/native/restart")
      .set("Host", "localhost").set("Origin", "http://localhost")
      .set("Authorization", "Bearer ignored").send({}).expect(202);
    assert.deepEqual(result.body, { authorization: `Bearer ${token}`, route: "/restart", method: "POST" });
    await app.post("/api/native/settings-read").set("Host", "localhost").send({}).expect(403);
    await app.post("/api/native/settings-save").set("Host", "localhost").set("Origin", "http://evil.test").send({}).expect(403);
    const settings = await app.post("/api/native/settings-read")
      .set("Host", "localhost").set("Origin", "http://localhost").send({}).expect(202);
    assert.deepEqual(settings.body, { authorization: `Bearer ${token}`, route: "/settings-read", method: "POST" });
    await app.get("/api/native/unlisted").expect(404);
  } finally {
    upstream.close();
  }
});

test("video content streams the authenticated byte range from the bridge", async () => {
  const token = "v".repeat(43);
  const seen: unknown[] = [];
  const bytes = Buffer.from([0, 0, 0, 8]);
  const upstream = createServer((incoming, outgoing) => {
    seen.push([incoming.url, incoming.headers.authorization, incoming.headers.range]);
    if (incoming.url === "/videos/video_01") {
      outgoing.writeHead(200, { "content-type": "application/json", connection: "close" });
      outgoing.end(JSON.stringify({ id: "video_01", status: "completed" }));
      return;
    }
    outgoing.writeHead(206, {
      "content-type": "video/mp4", "content-length": bytes.length, "content-range": "bytes 0-3/32",
      "accept-ranges": "bytes", connection: "close"
    });
    outgoing.end(bytes);
  }).listen(0, "127.0.0.1");
  try {
    await once(upstream, "listening");
    const address = upstream.address();
    assert(address && typeof address !== "string");
    const app = request(createApp(authenticated, { url: new URL(`http://127.0.0.1:${address.port}`), token }));
    const job = "/api/native/videos/video_01";
    await app.get(job).expect(200, { id: "video_01", status: "completed" });
    await app.get(`${job}/content`).set("Origin", "http://other.test").expect(403);
    await app.get("/api/native/videos/video%2F01/content").expect(400);
    const content = await app.get(`${job}/content`).set("Range", "bytes=0-3").buffer(true)
      .parse((response, done) => {
        const chunks: Buffer[] = [];
        response.on("data", chunk => chunks.push(chunk));
        response.on("end", () => done(null, Buffer.concat(chunks)));
        response.on("error", error => done(error, null));
      }).expect(206);
    assert.equal(content.headers["content-range"], "bytes 0-3/32");
    assert.deepEqual(content.body, bytes);
    assert.deepEqual(seen, [
      ["/videos/video_01", `Bearer ${token}`, undefined],
      ["/videos/video_01/content", `Bearer ${token}`, "bytes=0-3"]
    ]);
  } finally {
    upstream.close();
  }
});
