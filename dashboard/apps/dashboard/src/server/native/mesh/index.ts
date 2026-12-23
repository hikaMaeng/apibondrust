import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import type { ReadableStream } from "node:stream/web";
import type { Router } from "express";
import type { ServerEnv } from "../../env.js";

export function mountMeshRoute(router: Router, bridge: ServerEnv["bridge"]) {
  router.post("/mesh", async (request, response) => {
    if (!bridge) {
      response.status(503).json({ error: "bridge_unconfigured" });
      return;
    }
    const abort = new AbortController();
    response.once("close", () => abort.abort());
    try {
      const upstream = await fetch(new URL("/mesh", bridge.url), {
        method: "POST",
        headers: { Authorization: `Bearer ${bridge.token}`, "Content-Type": "application/json" },
        body: JSON.stringify(request.body),
        redirect: "error",
        signal: AbortSignal.any([abort.signal, AbortSignal.timeout(315_000)])
      });
      const type = upstream.headers.get("content-type") ?? "";
      if (!upstream.ok || !upstream.body || !["model/gltf-binary", "model/obj", "application/octet-stream"].includes(type)) {
        await upstream.body?.cancel();
        const busy = upstream.status === 409;
        response.status(busy ? 409 : upstream.status === 400 ? 400 : 502).json({ error: busy ? "busy" : "mesh_failed" });
        return;
      }
      response.set("X-Content-Type-Options", "nosniff");
      response.set("Content-Type", type);
      const size = upstream.headers.get("content-length");
      if (size) response.set("Content-Length", size);
      await pipeline(Readable.fromWeb(upstream.body as ReadableStream<Uint8Array>), response);
    } catch {
      if (!response.headersSent && !response.destroyed) response.status(503).json({ error: "bridge_unreachable" });
    }
  });
}
