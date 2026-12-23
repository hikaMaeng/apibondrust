import type { Models, NativeStatus, TestRequest, TestResult, VideoJob, Voices } from "../../common/native.js";

export class ApiError extends Error {}

export async function request<T>(action: string, body?: unknown): Promise<T> {
  const response = await fetch(`/api/native/${action}`, body === undefined ? undefined : {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body)
  });
  const result = await response.json();
  if (response.status === 401 && result.error === "login_required" && typeof window !== "undefined") {
    window.location.reload();
  }
  if (!response.ok) throw new ApiError(result.error);
  return result as T;
}

export const nativeApi = {
  status: () => request<NativeStatus>("status"),
  restart: () => request<void>("restart", {}),
  models: () => request<Models>("models"),
  voices: () => request<Voices>("voices"),
  video: (id: string) => request<VideoJob>(`videos/${encodeURIComponent(id)}`),
  test: (input: TestRequest) => request<TestResult>("test", input)
};

type Status = {
  data?: NativeStatus;
  error?: string;
  pending: boolean;
  updated?: Date;
};

export const statusModel = (() => {
  let value: Status = { pending: true };
  let active: Promise<void> | undefined;
  const listeners = new Set<() => void>();

  function update(next: Status) {
    value = next;
    for (const listener of listeners) listener();
  }

  return {
    read: () => value,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    refresh() {
      active ??= nativeApi.status()
        .then(data => update({ data, pending: false, updated: new Date() }))
        .catch(error => update({ error: error.message, pending: false }))
        .finally(() => { active = undefined; });
      return active;
    }
  };
})();
