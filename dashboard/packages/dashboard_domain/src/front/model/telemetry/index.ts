import type { TelemetrySnapshot } from "../../../common/telemetry.js";
import { request } from "../native.js";

type State = {
  data?: TelemetrySnapshot;
  error?: boolean;
};

export const telemetryModel = (() => {
  let current: State = {};
  let active: Promise<void> | undefined;
  const listeners = new Set<() => void>();

  function update(state: State) {
    current = state;
    for (const listener of listeners) listener();
  }

  return {
    read: () => current,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    refresh() {
      active ??= request<TelemetrySnapshot>("telemetry")
        .then(data => update({ data }))
        .catch(() => update({ data: current.data, error: true }))
        .finally(() => { active = undefined; });
      return active;
    }
  };
})();
