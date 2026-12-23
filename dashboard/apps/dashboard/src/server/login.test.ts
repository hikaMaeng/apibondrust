import assert from "node:assert/strict";
import test from "node:test";
import request from "supertest";
import { mkdtempSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { createApp } from "./app.js";
import { openLogin } from "./login/index.js";

test("native reads, writes and streams require a persisted admin session", async () => {
  const dir = mkdtempSync(join(tmpdir(), "apibond-login-"));
  let login = await openLogin(dir);
  try {
    const password = readFileSync(join(dir, "initial-password"), "utf8");
    const app = request(createApp(login.router));
    const post = (path: string) => app.post("/api/native/" + path).set("Host", "localhost").set("Origin", "http://localhost");
    for (const path of ["status", "videos/v/content", "tokens", "telemetry", "token-usage"])
      await app.get("/api/native/" + path).expect(401);
    await post("restart").send({}).expect(401);
    await post("mesh").send({}).expect(401);
    await post("auth/login").set("Origin", "https://other.test").send({}).expect(403);
    await post("auth/login").send({ username: "admin", password: "bad" }).expect(401);
    const result = await post("auth/login").send({ username: "admin", password }).expect(200);
    const cookie = result.headers["set-cookie"][0].split(";")[0];
    assert.match(result.headers["set-cookie"][0], /HttpOnly/i);
    login.close();
    login = await openLogin(dir);
    const next = request(createApp(login.router));
    await next.get("/api/native/status").set("Cookie", cookie).expect(503, { error: "bridge_unconfigured" });
    await next.post("/api/native/auth/logout").set("Host", "localhost").set("Origin","http://localhost")
      .set("Cookie", cookie).send({}).expect(200);
    await next.get("/api/native/status").set("Cookie", cookie).expect(401);
  } finally {
    login.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("a configured administrator signs in with the stored email only, including after restart", async () => {
  const dir = mkdtempSync(join(tmpdir(), "apibond-login-"));
  let login = await openLogin(dir);
  try {
    const password = readFileSync(join(dir, "initial-password"), "utf8");
    const db = new DatabaseSync(join(dir, "login.sqlite"));
    db.prepare('UPDATE "user" SET email = ?').run("owner@example.test");
    db.close();
    const signIn = (username: string) => request(createApp(login.router)).post("/api/native/auth/login")
      .set("Host", "localhost").set("Origin", "http://localhost").send({ username, password });
    await signIn("admin").expect(401);
    await signIn("admin@apibond.local").expect(401);
    await signIn(" Owner@Example.test ").expect(200);
    login.close();
    login = await openLogin(dir);
    await signIn("admin").expect(401);
    await signIn("owner@example.test").expect(200);
  } finally {
    login.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("bootstrap accepts six Unicode code points and rejects five", async () => {
  for (const char of ["a", "한", "🌳"]) {
    const dir = mkdtempSync(join(tmpdir(), "apibond-login-"));
    try {
      const path = join(dir, "initial-password");
      writeFileSync(path, char.repeat(5));
      await assert.rejects(openLogin(dir), /six characters/);
      writeFileSync(path, char.repeat(6));
      (await openLogin(dir)).close();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }
});
