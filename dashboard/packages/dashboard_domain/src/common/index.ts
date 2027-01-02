export const serviceDomain = Object.freeze({
  service: "dashboard",
  packageName: "dashboard_domain"
});

export type { Component, ComponentName, GeneratedImage, ImageProfile, ImageOptions, ModelRoutes, Models, NativeStatus, Probe, Restart,
  TestKind, TestRequest, TestResult, VideoJob } from "./native.js";
export { maxTestAudioBytes, maxMeshImageBytes } from "./native.js";
export { backendApis } from "./settings.js";
export type { BackendAuthScheme, BackendSettings, Binding, ModelSettings, ToolProfiles } from "./settings.js";
export type { ClassifierInventory } from "./classifiers.js";
export type { ModelTelemetry, TelemetryPoint, TelemetrySnapshot, TelemetrySummary } from "./telemetry.js";
