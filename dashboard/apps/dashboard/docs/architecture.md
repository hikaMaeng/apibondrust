# Architecture

Source is partitioned by runtime. Drill down from here.

| Path | Contract | Drill-down |
| --- | --- | --- |
| `src/server` | Express app, env validation, and process lifecycle. Serves the built front assets in production. | `src/server/app.ts#createApp` |
| `src/front` | Vite-built React shell. Not served directly in production; Express serves its build output. | `src/front/main.tsx` |

| Feature | Entry |
| --- | --- |
| Process overview and restart confirmation | [Overview](../src/front/overview/index.tsx) |
| Served model bindings and backend routing status | [ModelRouting](../src/front/model-routing/index.tsx) |
| Local model, backend, classifier, and MCP editors | [SettingsPage](../src/front/settings/index.tsx) |
| API token issuance, revocation and permissions | [API tokens](tokens.md) |
| Model request activity and history | [Model statistics](model-statistics.md) |
| Decision model inventories and apibond mappings | [ClassifierCatalog](../src/front/classifier-catalog/index.tsx) |
| Connectivity and inference tests | [Checks](../src/front/checks/index.tsx) |
| Browser-to-host API | [nativeRoutes](../src/server/native/index.ts) |
| Shared dark palette, typography and component tokens | [theme.css](../src/front/theme.css) |

Build output is a self-contained bundle under `dist/`, which the runtime image
copies. Nothing is resolved from a package manager at runtime.
