import express from "express";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { nativeRoutes } from "./native/index.js";
import type { ServerEnv } from "./env.js";

export function createApp(bridge?: ServerEnv["bridge"]) {
  const app = express();
  app.disable("x-powered-by");
  const serverDir = path.dirname(fileURLToPath(import.meta.url));
  const frontDir = path.resolve(serverDir, "../front");

  const health = (_request: express.Request, response: express.Response) => {
    response.json({
      status: "ok",
      service: "dashboard"
    });
  };

  app.get("/health", health);
  app.get("/api/health", health);
  app.use("/api/native", nativeRoutes(bridge));
  app.use("/api", (_request, response) => {
    response.status(404).json({ error: "not_found" });
  });

  app.use(express.static(frontDir));
  app.get("/{*path}", (_request, response) => {
    response.sendFile(path.join(frontDir, "index.html"));
  });

  return app;
}
