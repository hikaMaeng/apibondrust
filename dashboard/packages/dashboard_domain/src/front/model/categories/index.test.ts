import assert from "node:assert/strict";
import test from "node:test";
import { groupModels, groupStatistics } from "./index.js";

test("models appear once in each supported category", () => {
  const apis = ["openai", "responses", "anthropic", "embeddings", "systemone", "decisions",
    "speech", "transcriptions", "images", "mesh", "videos"];
  const groups = groupModels(apis, api => [api]);
  assert.deepEqual(groups, {
    llm: apis.slice(0, 3), embedding: ["embeddings"], classifier: ["systemone", "decisions"],
    tts: ["speech"], asr: ["transcriptions"], image: ["images"], mesh: ["mesh"], video: ["videos"], other: []
  });
  const rows = [{ model: "auto" }, { model: "mixed" }, { model: "retired" }, { model: "music" }];
  const stats = groupStatistics(rows, { state: "verified", models: [
    { id: "mixed", apis: ["responses", "openai", "images"], bindings: [] },
    { id: "music", apis: ["music"], bindings: [] }
  ] });
  assert.deepEqual(stats.llm, rows.slice(0, 2));
  assert.deepEqual(stats.image, [rows[1]]);
  assert.deepEqual(stats.other, rows.slice(2));
  assert.deepEqual(stats.tts, []);
});

test("statistics remain accessible without routing data", () => {
  const rows = [{ model: "auto" }, { model: "previous" }];
  const groups = groupStatistics(rows);
  assert.deepEqual(groups.llm, [rows[0]]);
  assert.deepEqual(groups.other, [rows[1]]);
});
