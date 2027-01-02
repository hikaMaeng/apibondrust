import type { ImageOptions, ImageProfile } from "../../../common/native.js";

// Individual input ranges are native form constraints. Check combinations here.
export function parseImageOptions(profile: ImageProfile, fields: FormData) {
  const options: ImageOptions = {};
  const value = (key: string) => String(fields.get(key) ?? "").trim();
  if (value("n")) options.n = Number(value("n"));
  if (profile.kind === "apple") {
    if (value("style")) options.style = value("style");
    return options;
  }
  if (value("width") || value("height")) {
    const width = Number(value("width"));
    const height = Number(value("height"));
    if (!width || !height) return "dimensions";
    if (profile.kind === "mac" && width * height > profile.maxPixels) return "pixels";
    options.size = `${width}x${height}`;
  }
  if (value("seed")) {
    const seed = value("seed");
    if (!/^(-1|[0-9]{1,19})$/.test(seed) ||
        BigInt(seed) + BigInt((options.n ?? 1) - 1) > BigInt(profile.maxSeed)) return "seed";
    options.seed = seed;
  }
  if (value("steps")) options.steps = Number(value("steps"));
  if (value("negative_prompt")) options.negative_prompt = value("negative_prompt");
  if (profile.kind === "mac") {
    if (value("sampler")) options.sampler = value("sampler");
    if (value("cfg_scale")) options.cfg_scale = Number(value("cfg_scale"));
    return options;
  }
  if (fields.has("noNegative")) options.negative_prompt = "";
  if (value("guidance")) options.guidance = Number(value("guidance"));
  if (value("user")) options.user = value("user");
  if (value("output_format")) options.output_format = value("output_format");
  if (options.output_format === "jpeg" || options.output_format === "webp") {
    if (value("output_compression")) options.output_compression = Number(value("output_compression"));
  } else if (value("response_format")) options.response_format = value("response_format");
  if (fields.has("noLoras")) options.loras = [];
  else if (fields.has("loraId")) {
    const ids = fields.getAll("loraId").map(id => String(id).trim());
    const weights = fields.getAll("weight");
    if (ids.includes("") || new Set(ids).size !== ids.length) return "adapters";
    options.loras = ids.map((id, i) => weights[i] ? { id, weight: Number(weights[i]) } : { id });
  }
  return options;
}
