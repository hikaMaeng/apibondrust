export type Binding = { backend: string; model: string; priority?: number; capabilities?: string[] };
export type ModelSettings = { backends: Binding[]; allow_raw?: boolean; priority_first?: boolean };

export const backendApis = ["openai", "anthropic", "responses", "embeddings", "speech", "transcriptions", "images", "videos"] as const;
export type BackendAuthScheme = "none" | "auto" | "bearer" | "x_api_key" | "x-api-key";
export type BackendSettings = {
  base_url: string;
  apis: string[];
  capacity?: number;
  cooldown_ms?: number;
  auth?: { scheme?: BackendAuthScheme; env?: string | null };
  headers?: Record<string, string>;
  health_path?: string | null;
  queue_path?: string | null;
};

export type SettingsSnapshot = {
  revision: string;
  models: Record<string, ModelSettings>;
  backends: Record<string, BackendSettings>;
  auto: Record<string, unknown> | null;
  decisions: Record<string, unknown> | null;
};

export type ProfileSnapshot = {
  revision: string;
  profileRevision: string | null;
  file: string;
  text: string | null;
};

export type ToolProfiles = {
  state: "ok" | "unavailable";
  profiles: {
    model: string;
    file: string;
    state: "defined" | "missing" | "invalid";
    servers: {
      name: string;
      enabled: boolean;
      transport: "http" | "stdio" | null;
      target: string | null;
    }[];
  }[];
};

export type EditJob = {
  id: string;
  state: "running" | "succeeded" | "failed";
  mode?: "unchanged" | "reloaded" | "restarted";
  error?: string;
};
