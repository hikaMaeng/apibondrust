# Testing

## Unit

```sh
npm run test --workspace dashboard
```

`src/server/app.test.ts` drives `createApp()` through supertest without binding
a port. Route behaviour belongs here; anything needing a real listener belongs
in the browser layer below.

## Type check

```sh
npm run lint --workspace dashboard
```

Checks the front and server tsconfigs separately, because they target different
runtimes.

## Deployed service

```sh
npm run deploy
```

Run from `dashboard/`. The Helios deployment verifies the runtime, public
dashboard, API model list and inference. Test changed features at
`https://apibond.neurondev.net/admin/` after deployment and record their outcome.

## Browser

Use the `headless-browser-test` skill against the deployed URL. Cover:

* `role=main` present, `role=heading` level 1 with the service name.
* `role=status` / `data-testid="service-state"` renders its line.
* The `Health` link resolves to a healthy response.

On the service test page, select each API and check its model list and inputs.
Run a speech test and check that the player loads audio. Upload a short recording
for transcription and check the response and gateway HTTP status.

For image and video generation, verify that the matching service tabs contain
the configured model aliases and that the test form offers those aliases.
Select Apple, set **Style** and **Images**, and check both downloads for a pair.
Switch to Mac and check that **Sampler** replaces **Style**. Reject 2048×2048
before submission. Switch to Studio and check that **File format** set to WebP
offers **Compression quality**. See the [image request fields](api.md#image-and-video-generation).
For video, check that
the job reaches completion, the player loads the MP4, and a byte-range request
returns HTTP 206.

Locators are the ones recorded in `docs/constraints.md`. Use those rather than
structural selectors, so markup refactors do not break the tests.

For [backend management](../src/front/settings/backends/index.tsx#L10), open
`#backends` and scope the picker and editor by their accessible names in
[Constraints](constraints.md#front-end). Use a fixture for settings saves.
Verify that the submitted revision and model bindings match the snapshot, that
only the selected backend changes, and that linked backends cannot be deleted.

For [model statistics](model-statistics.md#screen), use an isolated fixture with two LLM aliases and one embedding alias. Open Statistics and check both LLM regions in the active tabpanel. Select Last 24 hours and use ArrowRight to open Embeddings. Verify that the period stays selected and only the embedding alias appears. Check the empty status and collection alert separately.

## [Mesh checks](mesh.md)

Select the 3D tab and follow its test link. Choose a PNG by the source image label. Generate a GLB, rotate the preview, reset the view and verify the download. Check that the chat selector omits this alias. Run the Python bridge tests with `python -m unittest discover -s host` from the dashboard root.
