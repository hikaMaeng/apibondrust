import type { ClassifierInventory } from "../../common/classifiers.js";
import { request } from "./native.js";

type State = { data?: ClassifierInventory; failed?: boolean };

export const classifierModel = (() => {
  let state: State = {};
  let active: Promise<void> | undefined;
  const listeners = new Set<() => void>();
  function update(value: State) {
    state = value;
    for (const listen of listeners) listen();
  }

  return {
    read: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    refresh() {
      active ??= request<ClassifierInventory>("classifiers")
        .then(data => update({ data }))
        .catch(() => update({ failed: true }))
        .finally(() => { active = undefined; });
      return active;
    },
  };
})();
