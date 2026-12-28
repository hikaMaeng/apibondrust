import type { ModelRoutes } from "../../../common/native.js";

const categoryApis = {
  llm: ["openai", "anthropic", "responses"],
  embedding: ["embeddings"],
  classifier: ["decisions", "systemone"],
  tts: ["speech"],
  asr: ["transcriptions"],
  image: ["images"],
  mesh: ["mesh"],
  video: ["videos"]
};

export type ModelCategory = keyof typeof categoryApis | "other";
export const modelCategories = Object.keys(categoryApis) as (keyof typeof categoryApis)[];

export function groupModels<T>(models: T[], apisFor: (model: T) => string[]) {
  const groups: Record<ModelCategory, T[]> = {
    llm: [], embedding: [], classifier: [], tts: [], asr: [], image: [], mesh: [], video: [], other: []
  };
  for (const model of models) {
    const apis = apisFor(model);
    const matches = modelCategories.filter(id => categoryApis[id].some(api => apis.includes(api)));
    for (const id of matches) groups[id].push(model);
    if (!matches.length) groups.other.push(model);
  }
  return groups;
}

// See apps/dashboard/docs/model-statistics.md#screen. History can outlive a route.
export function groupStatistics<T extends { model: string }>(models: T[], routes?: ModelRoutes) {
  const byAlias = new Map(routes?.models.map(route => [route.id, route.apis]));
  return groupModels(models, item => item.model === "auto" ? ["openai"] : byAlias.get(item.model) ?? []);
}
