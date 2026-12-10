import type { BackendSettings, EditJob, ModelSettings, ProfileSnapshot, SettingsSnapshot, ToolProfiles } from "../../common/settings.js";
import { request } from "./native.js";

const pretty = (value: unknown) => JSON.stringify(value, null, 2);
const blankProfile = '{\n  "mcpServers": {}\n}\n';
type Scope = "models" | "backends" | "classifiers";

type Draft = {
  base: SettingsSnapshot;
  models: SettingsSnapshot["models"];
  autoText: string;
  decisionsText: string;
  renames: Record<string, string>;
};

type ProfileDraft = { model: string; base: ProfileSnapshot; text: string; remove: boolean };
type State = {
  draft?: Draft;
  profile?: ProfileDraft;
  tools?: ToolProfiles;
  busy?: boolean;
  error?: string;
  success?: EditJob["mode"];
};

const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms));
const errorCode = (error: unknown) => error instanceof Error ? error.message : "settings_unavailable";

export const settingsModel = (() => {
  let state: State = {};
  const listeners = new Set<() => void>();
  function update(fields: Partial<State>) {
    state = { ...state, ...fields };
    for (const listen of listeners) listen();
  }

  async function run(action: () => Promise<void>) {
    if (state.busy) return false;
    update({ busy: true, error: undefined, success: undefined });
    try { await action(); return true; }
    catch (error) { update({ error: errorCode(error) }); return false; }
    finally { update({ busy: false }); }
  }

  function freshDraft(base: SettingsSnapshot): Draft {
    return { base, models: base.models, autoText: pretty(base.auto),
      decisionsText: pretty(base.decisions), renames: {} };
  }

  async function load() {
    return freshDraft(await request<SettingsSnapshot>("settings-read", {}));
  }

  async function profile(model: string) {
    const base = await request<ProfileSnapshot>("tools-read", { model });
    update({ profile: { model, base, text: base.text ?? blankProfile, remove: false } });
  }

  async function poll(job: EditJob) {
    for (let count = 0; count < 200; count++) {
      await wait(1200);
      const result = await request<EditJob | null>("settings-job");
      if (!result || result.id !== job.id) throw new Error("apply_unknown");
      if (result.state === "failed") throw new Error(result.error ?? "apply_failed");
      if (result.state === "succeeded") return result.mode;
    }
    throw new Error("apply_unknown");
  }

  function edit(fields: Partial<Draft>) {
    if (state.draft && !state.busy) update({ draft: { ...state.draft, ...fields }, error: undefined, success: undefined });
  }

  function backendReferences(id: string) {
    const draft = state.draft;
    if (!draft) return [];
    return [...new Set([draft.base.models, draft.models].flatMap(models => Object.entries(models)
      .filter(([, model]) => model.backends.some(binding => binding.backend === id))
      .map(([alias]) => alias)))].sort();
  }

  async function applySettings(draft: Draft, scope: Scope, changes: Record<string, unknown>) {
    const { base } = draft;
    const body = { revision: base.revision, models: base.models, backends: base.backends, ...changes };
    const result = await poll(await request<EditJob>("settings-save", body));
    const next = await load();
    if (scope !== "models") {
      next.models = draft.models;
      next.renames = draft.renames;
    }
    if (scope !== "classifiers" && draft.autoText !== pretty(base.auto)) next.autoText = draft.autoText;
    if (scope !== "classifiers" && draft.decisionsText !== pretty(base.decisions)) next.decisionsText = draft.decisionsText;
    update({ draft: next, success: result, tools: undefined, profile: undefined });
  }

  return {
    read: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    open: (scope: Scope | "mcp", force = false) => run(async () => {
      if (scope === "mcp") {
        if (force || !state.tools) update({ tools: await request<ToolProfiles>("tools"), profile: undefined });
      } else if (force || !state.draft) {
        update({ draft: await load() });
      }
    }),
    edit,
    clearFeedback() {
      if (!state.busy && (state.success || (state.error && state.error !== "stale_settings"))) {
        update({ error: undefined, success: undefined });
      }
    },
    changeModel(alias: string, value: ModelSettings) {
      if (state.draft) edit({ models: { ...state.draft.models, [alias]: value } });
    },
    renameModel(old: string | undefined, alias: string) {
      const draft = state.draft;
      if (!draft || !alias.trim() || Object.hasOwn(draft.models, alias)) {
        update({ error: "duplicate_model" });
        return false;
      }
      const { models, renames, base } = draft;
      const result = { ...models, [alias]: old === undefined ? { backends: [] } : models[old] };
      const next = { ...renames };
      if (old !== undefined) {
        const origin = Object.keys(next).find(name => next[name] === old) ?? old;
        delete result[old];
        if (Object.hasOwn(base.models, origin)) {
          if (origin === alias) delete next[origin];
          else Object.defineProperty(next, origin, { value: alias, enumerable: true, writable: true, configurable: true });
        }
      }
      edit({ models: result, renames: next });
      return true;
    },
    removeModel(alias: string) {
      if (!state.draft) return;
      const models = { ...state.draft.models };
      delete models[alias];
      edit({ models, renames: Object.fromEntries(Object.entries(state.draft.renames).filter(([, target]) => target !== alias)) });
    },
    backendReferences,
    saveBackend: (id: string, backend: BackendSettings | null, creating = false) => run(async () => {
      const draft = state.draft;
      if (!draft) return;
      const { backends } = draft.base;
      const exists = Object.hasOwn(backends, id);
      if (creating && exists) throw new Error("duplicate_backend");
      if (!creating && !exists) throw new Error("stale_settings");
      if (backend) {
        await applySettings(draft, "backends", { backends: { ...backends, [id]: backend } });
      } else {
        if (backendReferences(id).length || Object.keys(backends).length <= 1) throw new Error("backend_delete_blocked");
        const next = { ...backends };
        delete next[id];
        await applySettings(draft, "backends", { backends: next });
      }
    }),
    save: (scope: Exclude<Scope, "backends">) => run(async () => {
      const draft = state.draft;
      if (!draft) return;
      if (scope === "models") {
        await applySettings(draft, scope, { models: draft.models, renames: draft.renames });
      } else {
        let auto: unknown, decisions: unknown;
        try { auto = JSON.parse(draft.autoText); decisions = JSON.parse(draft.decisionsText); }
        catch { throw new Error("invalid_json"); }
        await applySettings(draft, scope, { auto, decisions });
      }
    }),
    profile: (alias: string) => run(() => profile(alias)),
    editProfile(text: string | null) {
      if (state.profile && !state.busy)
        update({ profile: { ...state.profile, text: text ?? "", remove: text === null }, error: undefined, success: undefined });
    },
    saveProfile: () => run(async () => {
      const draft = state.profile;
      if (!draft) return;
      const { model, base, remove, text } = draft;
      const result = await poll(await request<EditJob>("tools-save", {
        model, revision: base.revision, profileRevision: base.profileRevision, text: remove ? null : text
      }));
      const tools = await request<ToolProfiles>("tools");
      await profile(model);
      update({ success: result, tools });
    })
  };
})();
