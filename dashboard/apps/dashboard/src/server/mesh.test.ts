import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:http";
import test from "node:test";
import request from "supertest";
import { createApp } from "./app.js";

test("mesh tests require the local origin, use bridge credentials and keep the binary body", async () => {
  const token = "m".repeat(43);
  const binary = Buffer.alloc(1024 * 1024 + 1, 0xff);
  binary.write("glTF");
  const seen: unknown[] = [];
  const server = createServer(async (req, res) => {
    let raw = "";
    for await (const part of req) raw += part;
    const payload = JSON.parse(raw);
    seen.push([req.method, req.url, req.headers.authorization, payload]);
    if (payload.busy) return res.writeHead(409).end();
    res.writeHead(200, { "content-type": "model/gltf-binary", "content-length": binary.length });
    res.end(binary);
  }).listen(0, "127.0.0.1");
  try {
    await once(server, "listening");
    const address = server.address();
    assert(address && typeof address === "object");
    const url = new URL("http://127.0.0.1:" + address.port);
    const api = request(createApp((_req, _res, next) => next(), { url, token }));
    const post = () => api.post("/api/native/mesh").set("Host", "localhost").set("Origin", "http://localhost");
    await post().set("Origin", "http://example.org").send({}).expect(403);
    const body = { image: "a".repeat(9000), output_format: "glb", model: "vision-flito-3d", pipeline: "256" };
    const res = await post().send(body).buffer(true).parse((stream, finish) => {
      const parts: Buffer[] = [];
      stream.on("data", part => parts.push(part));
      stream.on("end", () => finish(null, Buffer.concat(parts)));
    })
      .expect(200).expect("Content-Type", "model/gltf-binary").expect("Cache-Control", "no-store");
    assert.deepEqual(res.body, binary);
    assert.deepEqual(seen, [["POST", "/mesh", "Bearer " + token, body]]);
    await post().send({ busy: true }).expect(409, { error: "busy" });
  } finally {
    server.close();
  }
});
