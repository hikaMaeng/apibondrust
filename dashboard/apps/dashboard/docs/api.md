# API

## HTTP

The dashboard checks the [administrator session](login.md) on all native routes except the three login endpoints below. Missing sessions return HTTP 401.

| Route | Response | Defined in |
| --- | --- | --- |
| `GET /health` | `{ "status": "ok", "service": "dashboard" }` | `src/server/app.ts#createApp` |
| `GET /api/health` | same payload as `/health` | `src/server/app.ts#createApp` |
| `GET /api/native/auth/session` | Current sign-in state | [openLogin](../src/server/login/index.ts) |
| `POST /api/native/auth/login`, `POST /api/native/auth/logout` | Start or revoke a session | [openLogin](../src/server/login/index.ts) |
| `GET /api/native/token-usage` | Requests, successful responses and sampled token counts by ID for 30 UTC dates | [Telemetry.token_usage](../../../host/telemetry.py) |
| `GET /api/native/status` | Native PIDs, releases, gateway probe, request counts, restart state and verified model bindings. The dashboard adds the [entry script filename](../src/server/app.ts#dashboardEntry) as `dashboardEntry` when available so open tabs can detect a new build. | [nativeRoutes](../src/server/native/index.ts) |
| `GET /api/native/models` | Model IDs, chat IDs and the model IDs each service test accepts | [Runtime.models](../../../host/runtime.py#L165) |
| `GET /api/native/voices` | Registered voice IDs and names for the speech test | [Runtime.voices](../../../host/runtime.py) |
| `GET /api/native/classifiers` | Upstream decision model inventory, load status and verified apibond mappings | [nativeRoutes](../src/server/native/index.ts) |
| `GET /api/native/tools` | MCP profile filenames and projected server definitions | [nativeRoutes](../src/server/native/index.ts) |
| `GET /api/native/tokens`, `POST /api/native/tokens` | Read or change [API token settings](tokens.md) | [nativeRoutes](../src/server/native/index.ts) |
| `POST /api/native/settings-read`, `/tools-read` | Read editable documents from the local dashboard origin | [nativeRoutes](../src/server/native/index.ts) |
| `POST /api/native/settings-save`, `/tools-save` | Queue a revision-checked native configuration change from the local dashboard origin | [nativeRoutes](../src/server/native/index.ts) |
| `GET /api/native/settings-job` | Latest configuration operation result without document content | [nativeRoutes](../src/server/native/index.ts) |
| `POST /api/native/restart` | Accepts `{}`, returns HTTP 202; poll status for the result | [nativeRoutes](../src/server/native/index.ts) |
| `POST /api/native/test` | Runs a [service test](#service-tests) using the chosen API and reports the gateway status and elapsed time | [nativeRoutes](../src/server/native/index.ts) |
| `GET /api/native/videos/:id` | Video job status | [mountVideoRoutes](../src/server/native/videos/index.ts) |
| `GET /api/native/videos/:id/content` | MP4 stream with byte-range support | [mountVideoRoutes](../src/server/native/videos/index.ts) |
| `GET /*` | built front `index.html` (SPA fallback) | `src/server/app.ts#createApp` |

Static assets from the front build are served before the fallback.

## Service tests

The [test form](../src/front/checks/index.tsx) offers Chat Completions, Responses,
Anthropic Messages, Embeddings, System One, Decisions, speech synthesis, voice
listing, transcription, and [image and video generation](#image-and-video-generation).
[Bridge.test](../../../host/bridge.py) checks the
model against the running gateway's catalog before any model-specific request.
[Request schemas](../../../host/service_checks.py) define the accepted fields
and gateway paths. Transcription accepts up to 25 MB of audio and forwards it as
multipart. Speech synthesis returns WAV audio for playback. The result covers
the initial request and includes the gateway HTTP status, elapsed time and response.

### Image and video generation

Both tests send the selected model alias and the prompt. Image generation
requests base64 data and displays the first image. Video generation returns a
job ID. The [result panel](../src/front/checks/media/index.tsx) polls the job
while queued or running and loads the MP4 once it completes. The
[Windows bridge](../../../host/media_checks.py) reads the job from the gateway
and forwards byte ranges for video playback and download.

## Module surface

| Export | Contract | Defined in |
| --- | --- | --- |
| `createApp(bridge?)` | Builds the Express app with routes and static serving attached. | `src/server/app.ts#createApp` |
| `readEnv(source?)` | Validates the port, environment and optional bridge origin/token. | `src/server/env.ts#readEnv` |

`createApp` is separated from listening so tests can exercise routes without
binding a port; see `src/server/app.test.ts`.

## 3D meshes

[POST /api/native/mesh](mesh.md) accepts JSON with model, Base64 image, pipeline and output_format. It streams a file on success. A concurrent dashboard test returns 409.
