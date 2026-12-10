export type ClassifierInventory = {
  state: "verified" | "unverified";
  sources: { source: string; available: boolean }[];
  models: {
    model: string;
    source: string;
    load: "loaded" | "unloaded" | "unknown";
    direct: boolean;
    automatic: boolean;
  }[];
};
