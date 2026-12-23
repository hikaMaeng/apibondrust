import { betterAuth } from "better-auth";
import { getMigrations } from "better-auth/db/migration";
import { randomBytes } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import express from "express";

const bootstrapEmail = "admin@apibond.local";

export async function openLogin(directory: string) {
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  function persistentSecret(file: string) {
    const path = join(directory, file);
    if (!existsSync(path)) writeFileSync(path, randomBytes(32).toString("base64url"), { flag: "wx", mode: 0o600 });
    return readFileSync(path, "utf8").trim();
  }

  const database = new DatabaseSync(join(directory, "login.sqlite"));
  const options = {
    database,
    secret: persistentSecret("session.key"),
    // Only internal server calls. No generic auth handler or signup route.
    baseURL: "http://localhost",
    telemetry: { enabled: false },
    emailAndPassword: { enabled: true, autoSignIn: false, minPasswordLength: 6 },
    session: { expiresIn: 12 * 3600, disableSessionRefresh: true },
    advanced: {
      cookiePrefix: "apibond",
      defaultCookieAttributes: { httpOnly: true, sameSite: "strict" as const }
    }
  };
  const migrations = await getMigrations(options, { throwOnUnsafe: true });
  await migrations.runMigrations();
  const auth = betterAuth(options);
  if (!database.prepare('SELECT id FROM "user" LIMIT 1').get()) {
    const password = persistentSecret("initial-password");
    if (Array.from(password).length < 6) { database.close(); throw new Error("Initial password requires six characters"); }
    await auth.api.signUpEmail({ body: { email: bootstrapEmail, password, name: "admin" } });
  }
  const users = database.prepare('SELECT id, name FROM "user" LIMIT 2').all();
  if (users.length !== 1 || users[0].name !== "admin") {
    database.close();
    throw new Error("Expected exactly one administrator");
  }
  const admin = users[0];
  const account = database.prepare('SELECT email FROM "user" WHERE id = ?');
  const router = express.Router();
  let failures = 0;
  let nextTry = 0;
  let pending = false;

  router.post("/auth/login", express.json({ limit: "2kb" }), async (req, res) => {
    if (pending || Date.now() < nextTry) return res.status(429).json({ error: "slow_down" });
    pending = true;
    try {
      const password = req.body?.password;
      const email = account.get(admin.id)?.email;
      if (typeof email !== "string") return res.status(503).json({ error: "login_unavailable" });
      const username = typeof req.body?.username === "string" ? req.body.username.trim().toLowerCase() : "";
      const loginName = email === bootstrapEmail ? "admin" : email.toLowerCase();
      if (typeof password === "string" && password && username === loginName) {
        const result = await auth.api.signInEmail({ body: { email, password }, asResponse: true });
        if (result.ok) {
          failures = 0;
          return res.set("Set-Cookie", result.headers.getSetCookie()).json({ authenticated: true });
        }
        if (result.status >= 500) return res.status(503).json({ error: "login_unavailable" });
      }
      if (++failures >= 5) nextTry = Date.now() + 15_000;
      return res.status(401).json({ error: "invalid_login" });
    } catch {
      return res.status(503).json({ error: "login_unavailable" });
    } finally {
      pending = false;
    }
  });
  router.use(async (req, res, next) => {
    const headers = new Headers({ cookie: req.get("cookie") ?? "" });
    try {
      if (req.method === "POST" && req.path === "/auth/logout") {
        const result = await auth.api.signOut({ headers, asResponse: true });
        if (!result.ok) return res.status(503).json({ error: "logout_failed" });
        return res.set("Set-Cookie", result.headers.getSetCookie()).json({ authenticated: false });
      }
      const session = await auth.api.getSession({ headers });
      const authenticated = !!session && session.user.id === admin.id;
      if (req.method === "GET" && req.path === "/auth/session") return res.json({ authenticated });
      if (!authenticated) return res.status(401).json({ error: "login_required" });
      next();
    } catch {
      return res.status(503).json({ error: "login_unavailable" });
    }
  });
  return { router, close: () => database.close() };
}
