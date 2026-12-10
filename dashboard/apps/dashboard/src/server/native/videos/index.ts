import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import type { ReadableStream } from "node:stream/web";
import type { Router, Request, Response } from "express";
import type { ServerEnv } from "../../env.js";

export function mountVideoRoutes(router: Router, bridge: ServerEnv["bridge"]) {
  router.get("/videos/:id", (request, response) => relayVideo(request, response, bridge, false));
  router.get("/videos/:id/content", (request, response) => relayVideo(request, response, bridge, true));
}

async function relayVideo(request: Request, response: Response, bridge: ServerEnv["bridge"], content: boolean) {
  const id = request.params.id;
  if (typeof id !== "string" || !/^[A-Za-z0-9_-]{1,200}$/.test(id)) {
    response.status(400).json({ error: "invalid_request" });
    return;
  }
  if (!bridge) {
    response.status(503).json({ error: "bridge_unconfigured" });
    return;
  }
  const abort = new AbortController();
  response.once("close", () => abort.abort());
  try {
    const headers = new Headers({ Authorization: `Bearer ${bridge.token}` });
    const range = request.get("range");
    if (content && range) headers.set("Range", range);
    const upstream = await fetch(new URL(`/videos/${id}${content ? "/content" : ""}`, bridge.url), {
      headers,
      redirect: "error",
      signal: content ? abort.signal : AbortSignal.any([abort.signal, AbortSignal.timeout(10_000)])
    });
    if (upstream.status === 401) {
      await upstream.body?.cancel();
      response.status(503).json({ error: "bridge_auth" });
      return;
    }
    response.status(upstream.status);
    response.set("X-Content-Type-Options", "nosniff");
    for (const name of ["Content-Type", "Content-Length", "Content-Range", "Accept-Ranges"]) {
      const value = upstream.headers.get(name);
      if (value) response.set(name, value);
    }
    if (upstream.body) await pipeline(Readable.fromWeb(upstream.body as ReadableStream<Uint8Array>), response);
    else response.end();
  } catch {
    if (!response.headersSent && !response.destroyed) response.status(503).json({ error: "bridge_unreachable" });
  }
}
