import express from "express";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { nativeRoutes } from "./native/index.js";
import type { ServerEnv } from "./env.js";

// See docs/api.md. Compare only the filename because the HTTPS proxy adds /admin/.
export function dashboardEntry(html: string) {
  return html.match(/<script\b[^>]*\bsrc=["'][^"']*\/(index-[\w-]+\.js)["']/i)?.[1];
}

export function createApp(login: express.RequestHandler, bridge?: ServerEnv["bridge"]) {
  const app = express();
  app.disable("x-powered-by");
  const serverDir = path.dirname(fileURLToPath(import.meta.url));
  const frontDir = path.resolve(serverDir, "../front");
  const index = path.join(frontDir, "index.html");
  const entry = existsSync(index) ? dashboardEntry(readFileSync(index, "utf8")) : undefined;

  const health = (_request: express.Request, response: express.Response) => {
    response.json({
      status: "ok",
      service: "dashboard"
    });
  };

  app.get("/health", health);
  app.get("/api/health", health);
  app.use("/api/native", nativeRoutes(bridge, login, entry));
  app.use("/api", (_request, response) => {
    response.status(404).json({ error: "not_found" });
  });

  app.use(express.static(frontDir));
  app.get("/{*path}", (_request, response) => {
    response.sendFile(index);
  });

  return app;
}
