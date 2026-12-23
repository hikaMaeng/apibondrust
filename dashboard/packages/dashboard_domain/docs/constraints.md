# Constraints

* This is the only domain package for `apps/dashboard`.
* Do not create another domain-related package for the same app.
* Do not import from `apps/`.
* Keep domain invariants here instead of in app lifecycle wiring.
* Keep non-domain shared packages cohesive and standalone.

## Mesh tests

The [dashboard checks](../../../apps/dashboard/docs/mesh.md) consume meshModel from the front entry point. The model owns the image and download URLs and revokes them on replacement. The common entry point shares the upload limit with the Express route.
