# Usage

## Deploy

```sh
npm run deploy
```

Run from `dashboard/`. This invokes the parent repository's Helios deployment
script to test, build, and publish the native APIBOND release. See the
[deployment procedure](../../../../deploy/helios/README.md).

For local Docker development, use `npm run deploy:docker dashboard` with an
isolated test runtime.

## Configuration

| Variable | Required | Contract |
| --- | --- | --- |
| `PORT` | yes | Integer in `10000-59999`. Validated at startup by `readEnv`. |
| `NODE_ENV` | no | `development`, `test`, or `production`. Defaults to `development`. |

Defaults live in `docker/env.defaults`, which is committed. The deploy copies it
to `docker/.env` when that file is absent; `docker/.env` is git-ignored and is
where local overrides go.

## Importing the domain package

```ts
import { /* ... */ } from "dashboard_domain";
```

Always by workspace package name — never a relative path across the package
boundary. The app may depend on the package; the package must not depend on the
app.
