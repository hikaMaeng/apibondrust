# API

Public exports:

| Export | Purpose |
| --- | --- |
| `dashboard_domain` | Common domain entrypoint. |
| `dashboard_domain/common` | Runtime-neutral domain entrypoint. |
| `dashboard_domain/server` | Server-only domain entrypoint. |
| `dashboard_domain/front` | Front-only domain entrypoint. |

Add APIs only when a requested product behavior needs a durable domain contract.
