# Constraints

* This is the only domain package for `apps/dashboard`.
* Do not create another domain-related package for the same app.
* Do not import from `apps/`.
* Keep domain invariants here instead of in app lifecycle wiring.
* Keep non-domain shared packages cohesive and standalone.

## Model categories

Overview and Statistics use [groupModels](../src/front/model/categories/index.ts#groupModels) from `dashboard_domain/front`. A model appears once per matching category even when several APIs match. [Statistics](../../../apps/dashboard/docs/model-statistics.md#screen) also retains aliases missing from the current configuration.

## Image tests

The [image form](../../../apps/dashboard/docs/api.md#image-and-video-generation) uses
[parseImageOptions](../src/front/model/images/index.ts#parseImageOptions) from the front entry.
Preserve decimal seed strings and explicit zeros. Omitting a negative prompt or
LoRA list keeps the Studio default. An empty string or list disables that default.

## Mesh tests

The [dashboard checks](../../../apps/dashboard/docs/mesh.md) consume meshModel from the front entry point. The model owns the image and download URLs and revokes them on replacement. The common entry point shares the upload limit with the Express route.
