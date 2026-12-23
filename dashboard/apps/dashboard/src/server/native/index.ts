import express from "express";
import { maxTestAudioBytes, maxMeshImageBytes } from "dashboard_domain/common";
import type { ServerEnv } from "../env.js";
import { mountMeshRoute } from "./mesh/index.js";
import { mountVideoRoutes } from "./videos/index.js";

const timeout = { status: 12_000, models: 10_000, restart: 10_000, test: 65_000 };

export function nativeRoutes(bridge: ServerEnv["bridge"], login: express.RequestHandler, dashboardEntry?: string) {
  const router = express.Router();
  router.use((request, response, next) => {
    response.set("Cache-Control", "no-store");
    const host = request.get("host") ?? "";
    const origin = request.get("origin");
    const local = /^(?:127\.0\.0\.1|localhost)(?::[1-9][0-9]{0,4})?$/.test(host);
    const mutate = request.method === "POST";
    if (!local || (origin && origin !== `http://${host}`) ||
        request.get("sec-fetch-site") === "cross-site" ||
        (mutate && (!origin || !request.is("application/json")))) {
      response.status(403).json({ error: "forbidden" });
      return;
    }
    next();
  });
  router.use(login);
  const editors = ["settings-read", "settings-save", "tools-read", "tools-save"] as const;
  const editorRoutes = new Set<string>([...editors, "tokens"]);
  const defaultBody = express.json({ limit: "8kb" });
  const editorBody = express.json({ limit: "2mb" });
  const meshBody = express.json({ limit: 4 * Math.ceil(maxMeshImageBytes / 3) + 8192 });
  const testBody = express.json({ limit: 4 * Math.ceil(maxTestAudioBytes / 3) + 8192 });
  router.use((request, response, next) => {
    const parser = request.path === "/mesh" ? meshBody : request.path === "/test" ? testBody
      : editorRoutes.has(request.path.slice(1)) ? editorBody : defaultBody;
    parser(request, response, next);
  });

  mountMeshRoute(router, bridge);
  mountVideoRoutes(router, bridge);

  const routes = [
    { method: "get", endpoints: ["status", "models", "voices", "classifiers", "tools", "settings-job", "tokens", "telemetry", "token-usage"] },
    { method: "post", endpoints: ["restart", "test", "tokens", ...editors] }
  ] as const;
  for (const { method, endpoints } of routes) for (const endpoint of endpoints) {
    router[method](`/${endpoint}`, async (request, response) => {
      if (!bridge) {
        response.status(503).json({ error: "bridge_unconfigured" });
        return;
      }
      try {
        const headers = new Headers({ Authorization: `Bearer ${bridge.token}`, "Content-Type": "application/json" });
        const audioTest = endpoint === "test" && ["speech", "transcriptions"].includes(request.body?.kind);
        const mediaTest = endpoint === "test" && ["images", "videos"].includes(request.body?.kind);
        const upstream = await fetch(new URL(`/${endpoint}`, bridge.url), {
          method: method.toUpperCase(),
          headers,
          body: method === "post" ? JSON.stringify(request.body ?? {}) : undefined,
          redirect: "error",
          signal: AbortSignal.timeout(mediaTest ? 315_000 : audioTest ? 135_000 : timeout[endpoint as keyof typeof timeout] ?? 10_000)
        });
        if (upstream.status === 401) {
          response.status(503).json({ error: "bridge_auth" });
          return;
        }
        const payload = await upstream.json();
        if (endpoint === "status" && upstream.ok && dashboardEntry && payload && typeof payload === "object") {
          Object.assign(payload, { dashboardEntry });
        }
        response.status(upstream.status).json(payload);
      } catch {
        response.status(503).json({ error: "bridge_unreachable" });
      }
    });
  }

  const malformed: express.ErrorRequestHandler = (_error, _request, response, _next) => {
    response.status(400).json({ error: "invalid_request" });
  };
  router.use(malformed);
  return router;
}
