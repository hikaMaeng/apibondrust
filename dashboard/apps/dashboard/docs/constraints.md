# Constraints

## Blast radius

| Surface | Consumers | Invariants (do not break) |
| --- | --- | --- |
| `GET /health`, `GET /api/health` | deploy verification, container `HEALTHCHECK`, browser smoke tests | Stays unauthenticated, side-effect free, and answers before the front assets load. Changing the path breaks the deploy report and the image health probe together. |
| `readEnv` (`src/server/env.ts`) | process start | Rejects a `PORT` outside `10000-59999` and an unknown `NODE_ENV` by throwing at startup, never by falling back to a default. |
| static asset serving | every browser route | The SPA fallback must not shadow `/health`; route order in `createApp` is load-bearing. |

## Runtime

* Port comes from env only, validated before use. No source file embeds one.
* The process must exit on `SIGTERM`; the container stops by signal.
* Production serving is Express only. The Vite dev server is a development tool
  and is never the deployed surface.

## Front end

UI uses shadcn/ui components, Tailwind CSS, and Radix primitives. Markup is
written for headless-browser verification; see the `headless-browser-test`
skill for the contract shape.

Approved locators, which tests may rely on:

| Locator | Element |
| --- | --- |
| `role=banner` / `nav[aria-label="Primary"]` | header navigation |
| `role=main` | main content landmark |
| `role=heading` level 1, id `page-title` | page title |
| `role=status`, `data-testid="service-state"` | runtime status line |
| `role=link` name `Health` | health endpoint link |

The service test form is named **API test** in English. Use its **API** and
**Model** labels for the selectors, **Audio file** for transcription uploads and
**Run API test** for submission. The **Result** region contains a status and,
after successful synthesis, a player named **Generated audio**.

Image and video generation use the **Prompt** field and **Generate** button in
the same form. For [image options](api.md#image-and-video-generation), use
**Style** and **Images** for Apple, **Sampler** for Mac, and **File format**
for Studio. Selectors have the combobox role. Each **Generated image** has a
**Download** link, numbered for batches. The **Generated video** player also
has a **Download** link.

| `role=region` name `Backend list`, scoped `role=button` name backend ID | backend picker in [Backends](../src/front/settings/backends/index.tsx#L10) |
| `role=form` name backend ID or `New backend`, controls by visible label | backend settings in [BackendEditor](../src/front/settings/backends/editor.tsx#L27) |

Removing or renaming any of these is a breaking change for the smoke tests.
Prefer adding a new hook over repurposing one.
The Statistics link opens a single main region with a tablist named by the page heading and pressed-state period buttons. Each model in the active tabpanel has its own region named by its alias. Scope the Backend table and chart queries to that region. Loading and empty messages use status. Collection failures use alert.

## [3D tests](mesh.md)

The 3D tab and the image upload use the public model alias. Keep the OpenAI backend mapping. The test form uses accessible file, resolution and format labels. The GLB canvas has an image role and a translated name.
