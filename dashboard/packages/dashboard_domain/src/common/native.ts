export type ComponentName = "gateway" | "worker" | "server";

export type Component = {
  name: ComponentName;
  pid: number | null;
  port: number | null;
  release: string | null;
};

export type Restart = {
  state: "running" | "succeeded" | "failed";
  error?: "drain_timeout" | "restart_failed";
};

export type Probe = {
  http: number | null;
  ms: number;
};

export type ModelBinding = {
  backend: string;
  model: string;
  priority: number;
  available: boolean | null;
};

export type ModelRoutes = {
  state: "verified" | "unverified" | "unavailable";
  models: { id: string; apis: string[]; bindings: ModelBinding[] | null }[];
  features?: {
    auto: { mode: string | null; baseline: string | null; economy: string | null; classifier: string | null } | null;
    decisions: { model: string | null } | null;
  };
};

export type NativeStatus = {
  dashboardEntry?: string;
  components: Component[] | null;
  gateway: Probe & { observed: number | null };
  requests: { active: number; queued: number } | null;
  modelRoutes?: ModelRoutes;
  restart: Restart | null;
};

type ModelTest = "responses" | "messages" | "embeddings" | "systemone" | "decisions" | "speech" | "transcriptions" | "images" | "videos";
type ServiceTest = ModelTest | "voices";
export const maxMeshImageBytes = 10 * 1024 * 1024;
export type MeshOptions = { sizes: string[]; defaultSize: string };
export const maxTestAudioBytes = 25_000_000;

export type ImageProfile =
  | { kind: "apple"; maxImages: number; styles: string[] }
  | { kind: "mac"; maxImages: number; maxGuidance: number; maxSeed: string; maxPixels: number; samplers: string[] }
  | { kind: "unsloth"; maxImages: number; maxGuidance: number; maxSeed: string };

export type ImageOptions = {
  n?: number; style?: string; size?: string; steps?: number; seed?: string; negative_prompt?: string;
  sampler?: string; cfg_scale?: number; guidance?: number; output_format?: string;
  output_compression?: number; response_format?: string; user?: string;
  loras?: { id: string; weight?: number }[];
};

export type Models = Probe & {
  ids: string[];
  chatIds: string[];
  meshOptions?: Record<string, MeshOptions>;
  imageOptions?: Record<string, ImageProfile>;
  apiIds?: Partial<Record<ModelTest | "mesh", string[]>>;
};
export type Voices = Probe & { voices: { id: string; name: string | null }[] };
export type GeneratedImage = { mime: "image/png" | "image/jpeg" | "image/webp"; base64: string };
export type VideoJob = {
  id: string;
  status: "queued" | "in_progress" | "completed" | "failed" | "cancelled";
  progress?: number;
  error?: string;
};

export type TestRequest =
  | { kind: "connectivity" }
  | { kind: "chat"; model: string; prompt: string; stream: boolean }
  | { kind: "responses" | "messages" | "embeddings" | "videos"; model: string; input: string }
  | { kind: "images"; model: string; input: string; options?: ImageOptions }
  | { kind: "systemone" | "decisions"; model: string; input: string; question: string }
  | { kind: "speech"; model: string; input: string; voice: string }
  | { kind: "transcriptions"; model: string; fileName: string; audio: string }
  | { kind: "voices" };

export type TestKind = TestRequest["kind"];

export type TestResult =
  | { kind: "connectivity"; health: Probe; models: Models }
  | ({ kind: "chat"; model: string; output: string; frames: number | null;
       done: boolean; stream: boolean } & Probe)
  | ({
      kind: ServiceTest;
      model: string | null;
      ok: boolean;
      output: string;
      truncated: boolean;
      audio: string | null;
      image?: GeneratedImage;
      images?: GeneratedImage[];
      video?: VideoJob;
      timedOut: boolean;
    } & Probe);
