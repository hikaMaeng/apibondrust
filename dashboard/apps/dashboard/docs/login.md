# Administrator login

Open the dashboard on the local HTTP port or at `/admin/` over HTTPS. Use the administrator email as the username. A fresh installation accepts `admin` until the administrator sets an email address. The [login form](../src/front/login/index.tsx) checks the current session before mounting dashboard pages. The dashboard offers no public registration.

On first start the [server](../src/server/login/index.ts) creates an administrator and a random password. Read the password once on the Docker host with `docker compose exec -T dashboard cat /app/data/initial-password`. Store it in a password manager and remove that file. Better Auth stores the password hash and sessions in SQLite. Back up the `dashboard_login` volume, including the session key, before upgrades.

The [native router](../src/server/native/index.ts) checks the origin and session before forwarding control requests, video streams and reports. Under `/api/native/auth/`, GET `session` checks the cookie, POST `login` accepts a username and password, and POST `logout` revokes the session. Sessions expire after 12 hours. Health checks and static assets remain public.

The HTTPS proxy must forward cookies, set Secure and scope cookies to `/admin/`. It must validate the public origin before translating it to the local origin. The gateway has its own loopback management credential. [Inference tokens](tokens.md) cannot sign in to the dashboard.
