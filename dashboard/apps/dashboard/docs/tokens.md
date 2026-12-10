# API tokens

Open **API tokens** in the dashboard to issue or revoke a token or require tokens for client requests. Copy the token value after you issue it. Select its ID to change the HTTP header or the models it can use.

New tokens can use every model. Models added later start enabled for existing tokens. The default header is `Authorization: Bearer <token>`. Other headers, including `x-api-key`, take the token value directly. When token authentication is on, the gateway returns 401 for missing or invalid tokens, including on `/healthz`. When it is off, the gateway uses `inbound_auth` from `apibond.json`.

The gateway filters `/v1/models` to the models the token can use. A request for a disabled model returns 403. A token with model restrictions must name an allowed model for requests that usually infer it from state or a default. Use `x-apibond-model` on endpoints without a model field. Raw mode requires access to every model. The `auto` alias also requires access to both of its configured target models.

## Management API

The dashboard calls `/api/native/tokens`. Local scripts can call `GET /admin/tokens` and `POST /admin/tokens` on the gateway port. The gateway requires a loopback connection and `Authorization: Bearer <APIBOND_ADMIN_TOKEN>` for both. Local health and status checks can use the same admin credential at `/admin/healthz` and `/admin/status`.

| POST JSON | Effect |
| --- | --- |
| `{"action":"issue"}` | Issue a token. The response includes its ID and value in `issued`. |
| `{"action":"delete","id":"…"}` | Revoke the token. |
| `{"action":"set_enabled","enabled":true}` | Require a token for subsequent client requests. |
| `{"action":"update","revision":"…","id":"…","header":"x-api-key","disabled_models":["…"]}` | Save the header and disabled models. Take `revision` from the latest GET response. Refresh on 409. |

GET returns the toggle, revision, served models and token metadata. POST returns the updated snapshot in `settings`. The gateway stores digests and settings in `.apibond/tokens.json` beside the main configuration. API changes take effect as soon as the gateway saves that file, including across gateway restarts.

## Source and browser locators

- [TokensPage](../src/front/settings/tokens/index.tsx) renders the list and details. Locate the server toggle and model checkboxes by label, and scope the revoke button to the list item named by its token ID.
- [tokenModel](../../../packages/dashboard_domain/src/front/model/tokens/index.ts) owns the settings and detail draft.
- [Gateway token store](../../../../crates/apibond-gateway/src/tokens/mod.rs) validates settings and credentials. [Admin routes](../../../../crates/apibond-gateway/src/admin.rs) expose the management API.
