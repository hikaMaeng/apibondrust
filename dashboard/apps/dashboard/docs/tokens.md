# API tokens

Open **API tokens** in the dashboard to issue or revoke a token. The first token turns authentication on. Revoking the last token returns the gateway to its configured inbound policy. The live installation uses `inbound_auth.mode = none`, so callers can then use the API without a token. Copy the token value after you issue it. Select its ID to change the HTTP header or the models it can use.

New tokens can use every model. Models added later start enabled for existing tokens. The default header is `Authorization: Bearer <token>`. Other headers, including `x-api-key`, take the token value directly.

Clients on `192.168.0.0/16` can call `http://192.168.0.128:18180/v1` directly and use every model without a token. Requests through `https://apibond.neurondev.net/v1` follow the token policy even on the LAN. When authentication is active, missing or invalid credentials return 401. The model list and inference calls use the same token permissions.

## Docker Desktop

Containers on this Windows host can use `http://host.docker.internal:18180/v1` without a token. The [gateway](../../../../crates/apibond-gateway/src/tokens/mod.rs) checks that the TCP peer is on loopback and that every supplied authority (Host or request target) names `host.docker.internal`. A local process using the same address and Host also qualifies. The exception excludes requests marked by the domain proxy. Management routes under `/admin/` still require the admin token.

## How the gateway recognizes domain requests

Nginx Proxy Manager (NPM) on the central PC handles HTTPS and forwards API calls to GF over HTTP. In the `/v1/` location NPM replaces the client’s header with a single marker.

```nginx
proxy_set_header X-Apibond-Domain "1";
```

The [GF listener](../../../../crates/apibond-gateway/src/ingress.rs) accepts only the configured proxy address on port 18181. It rejects requests outside `/v1/` and missing, duplicate or invalid markers. The [gateway](../../../../crates/apibond-gateway/src/tokens/mod.rs) ignores forwarded IP claims when deciding whether to require a token. The marker also disables LAN exemptions on port 18180.

## Usage

The table shows requests, successes and reported input and output counts for each token ID over 30 UTC dates. It includes revoked IDs until their records expire. A dash means no sample. Anonymous traffic has no token ID. The gateway sends statistics to the [host collector](../../../host/telemetry.py) in batches. It keeps the last 4 KiB of supported responses for parsing. Busy buffers, interruptions and responses without readable usage can leave gaps. Use these figures for monitoring.

The dashboard reads `/api/native/token-usage` every 15 seconds. The [usage table](../src/front/settings/tokens/usage/index.tsx) displays the number of contributing responses beside each token total.

The gateway filters `/v1/models` to the models the token can use. A request for a disabled model returns 403. A token with model restrictions must name an allowed model for requests that usually infer it from state or a default. Use `x-apibond-model` on endpoints without a model field. Raw mode requires access to every model. The `auto` alias also requires access to both of its configured target models.

## Management API

The dashboard calls `/api/native/tokens`. Local scripts can call `GET /admin/tokens` and `POST /admin/tokens` on the gateway port. The gateway requires a loopback connection and `Authorization: Bearer <APIBOND_ADMIN_TOKEN>` for both. Local health and status checks can use the same admin credential at `/admin/healthz` and `/admin/status`.

| POST JSON | Effect |
| --- | --- |
| `{"action":"issue"}` | Issue a token. The response includes its ID and value in `issued`. |
| `{"action":"delete","id":"…"}` | Revoke the token. |
| `{"action":"update","revision":"…","id":"…","header":"x-api-key","disabled_models":["…"]}` | Save the header and disabled models. Take `revision` from the latest GET response. Refresh on 409. |

GET returns the derived authentication state, revision, served models and token metadata. POST returns the updated snapshot in `settings`. The gateway stores digests and settings in `.apibond/tokens.json` beside the main configuration. API changes take effect as soon as the gateway saves that file, including across gateway restarts.

## Source and browser locators

- [TokensPage](../src/front/settings/tokens/index.tsx) renders the list and details. Locate the model checkboxes by label, and scope the revoke button to the list item named by its token ID.
- [tokenModel](../../../packages/dashboard_domain/src/front/model/tokens/index.ts) owns the settings and detail draft.
- [Gateway token store](../../../../crates/apibond-gateway/src/tokens/mod.rs) validates settings and credentials. [Admin routes](../../../../crates/apibond-gateway/src/admin.rs) expose the management API.
