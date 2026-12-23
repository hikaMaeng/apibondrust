import { createApp } from "./app.js";
import { readEnv } from "./env.js";

import { openLogin } from "./login/index.js";

const env = readEnv();
const login = await openLogin("data");
const app = createApp(login.router, env.bridge);

const server = app.listen(env.port, () => {
  console.log(`dashboard listening on ${env.port}`);
});

// The container stops by signal. Without this the process ignores SIGTERM and
// the runtime waits out its kill timeout on every restart and deploy.
for (const signal of ["SIGTERM", "SIGINT"] as const) {
  process.on(signal, () => {
    console.log(`dashboard received ${signal}, closing`);
    server.close(() => { login.close(); process.exit(0); });
  });
}
