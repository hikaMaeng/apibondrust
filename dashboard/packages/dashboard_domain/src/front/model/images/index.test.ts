import assert from "node:assert/strict";
import test from "node:test";
import { parseImageOptions } from "./index.js";

const mac = { kind: "mac" as const, maxImages: 1, maxSeed: "9223372036854775807", maxGuidance: 30,
  maxPixels: 1536 * 1024, samplers: ["euler"] };
const studio = { kind: "unsloth" as const, maxImages: 10, maxSeed: "9007199254740991", maxGuidance: 20 };

test("omit empty fields and preserve zero and exact 64-bit seeds", () => {
  const form = new FormData();
  assert.deepEqual(parseImageOptions(mac, form), {});
  form.set("width", "896");
  assert.equal(parseImageOptions(mac, form), "dimensions");
  form.set("height", "2048");
  assert.equal(parseImageOptions(mac, form), "pixels");
  form.set("height", "640");
  form.set("cfg_scale", "0");
  form.set("seed", mac.maxSeed);
  assert.deepEqual(parseImageOptions(mac, form), { size: "896x640", seed: mac.maxSeed, cfg_scale: 0 });
  form.set("style", "emoji");
  assert.deepEqual(parseImageOptions({ kind: "apple", styles: ["emoji"], maxImages: 4 }, form), { style: "emoji" });
});

test("validate the last seed, avoid conflicting formats and preserve explicit empty selections", () => {
  const form = new FormData();
  form.set("seed", studio.maxSeed);
  form.set("n", "2");
  assert.equal(parseImageOptions(studio, form), "seed");
  form.set("seed", "0");
  form.set("response_format", "url");
  form.set("output_format", "jpeg");
  form.set("output_compression", "0");
  form.set("loraId", "p");
  form.set("weight", "0");
  const options = { seed: "0", n: 2, output_format: "jpeg", output_compression: 0 };
  assert.deepEqual(parseImageOptions(studio, form), { ...options, loras: [{ id: "p", weight: 0 }] });
  form.append("loraId", " p ");
  assert.equal(parseImageOptions(studio, form), "adapters");
  form.set("noLoras", "on");
  form.set("noNegative", "on");
  assert.deepEqual(parseImageOptions(studio, form), { ...options, loras: [], negative_prompt: "" });
});
