import { request } from "../native.js";

type Token = { id: string; header: string; disabled_models: string[] };
type Settings = { enabled: boolean; revision: string; models: string[]; auto_models: string[] | null; tokens: Token[] };
type Issued = { id: string; secret: string };
type Change = { action: "issue" }
  | { action: "delete"; id: string }
  | { action: "set_enabled"; enabled: boolean }
  | ({ action: "update"; revision: string } & Token);

export const tokenModel = (() => {
  const view = {
    settings: undefined as Settings | undefined,
    issued: undefined as Issued | undefined,
    draft: undefined as Token | undefined,
    error: undefined as string | undefined,
    selection: "",
    busy: false,
    saved: false
  };
  let version = 0;
  const listeners = new Set<() => void>();
  function notify() {
    version += 1;
    for (const listener of listeners) listener();
  }
  function resetDraft() {
    const token = view.settings?.tokens.find(token => token.id === view.selection);
    view.draft = token && { ...token, disabled_models: [...token.disabled_models] };
  }
  async function perform(action: () => Promise<void>) {
    if (view.busy) return;
    view.busy = true;
    view.saved = false;
    view.error = undefined;
    notify();
    try {
      await action();
      resetDraft();
    } catch (error) {
      view.error = error instanceof Error ? error.message : "request_failed";
    } finally {
      view.busy = false;
      notify();
    }
  }
  function change(body: Change) {
    return perform(async () => {
      const result = await request<{ settings: Settings; issued: Issued | null }>("tokens", body);
      view.settings = result.settings;
      if (result.issued && listeners.size && !view.selection) view.issued = result.issued;
      if (body.action === "delete" && view.issued?.id === body.id) view.issued = undefined;
      view.saved = true;
    });
  }
  return {
    view,
    version: () => version,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    open(id: string) {
      if (view.selection === id) return;
      view.selection = id;
      view.saved = false;
      view.error = undefined;
      if (id) view.issued = undefined;
      resetDraft();
      notify();
    },
    refresh: () => perform(async () => { view.settings = await request<Settings>("tokens"); }),
    issue: () => change({ action: "issue" }),
    remove: (id: string) => change({ action: "delete", id }),
    setEnabled: (enabled: boolean) => change({ action: "set_enabled", enabled }),
    dismiss() {
      if (!view.issued) return;
      view.issued = undefined;
      notify();
    },
    header(header: string) {
      if (!view.draft) return;
      view.draft.header = header;
      notify();
    },
    model(model: string, enabled: boolean) {
      if (!view.draft) return;
      const disabled = view.draft.disabled_models;
      view.draft.disabled_models = enabled ? disabled.filter(id => id !== model) : [...disabled, model];
      notify();
    },
    save() {
      if (!view.settings || !view.draft) return;
      return change({ action: "update", revision: view.settings.revision, ...view.draft });
    }
  };
})();
