export type TelemetrySummary = {
  requests: number;
  successes: number;
  failures: number;
  clientErrors: number;
  cancelled: number;
  successRate: number | null;
  outputTokens: number | null;
  tokenSamples: number;
  outputRate: number | null;
  firstP50: number | null;
  firstP90: number | null;
  durationP50: number | null;
  durationP90: number | null;
};

export type TelemetryPoint = {
  at: number;
  firstP50: number | null;
  outputRate: number | null;
};

export type TelemetryWindow = {
  summary: TelemetrySummary;
  points: TelemetryPoint[];
  backends: (TelemetrySummary & { backend: string | null })[];
};

export type ModelTelemetry = {
  model: string;
  todayOutputTokens: number | null;
  historySuccessRate: number | null;
  hour: TelemetryWindow;
  day: TelemetryWindow;
  history: { at: number; requests: number; successRate: number | null }[];
};

export type TelemetrySnapshot = {
  available: boolean;
  lastPoll: number | null;
  models: ModelTelemetry[];
};
