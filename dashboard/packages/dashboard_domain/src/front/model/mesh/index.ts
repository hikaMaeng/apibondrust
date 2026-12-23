import { maxMeshImageBytes, type MeshOptions } from "../../../common/native.js";

export const meshFormats = ["glb", "ply", "obj"] as const;
type Format = typeof meshFormats[number];

export const meshModel = (() => {
  const listeners = new Set<() => void>();
  let version = 0;
  function emit() {
    version++;
    for (const listener of listeners) listener();
  }
  let file: File | undefined;
  let image: string | undefined;
  let format: Format = "glb";
  let active = "";
  let sizes: string[] = [];
  let size = "";
  let pending = false;
  let fault: "file" | "busy" | "failed" | undefined;
  let result: { url: string; blob: Blob; format: Format; ms: number; size: string; model: string } | undefined;

  function clearResult() {
    if (result) URL.revokeObjectURL(result.url);
    result = undefined;
    fault = undefined;
  }

  return {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    version: () => version,
    read: () => ({ file, image, format, active, sizes, size, pending, result, fault }),
    activate(model: string, options: MeshOptions) {
      if (pending) return;
      if (model !== active || !options.sizes.includes(size)) {
        clearResult();
        active = model;
        size = options.defaultSize;
      }
      sizes = options.sizes;
      emit();
    },
    select(next?: File) {
      if (pending) return;
      clearResult();
      if (image) URL.revokeObjectURL(image);
      file = next;
      if (next && (!["image/png", "image/jpeg"].includes(next.type) || !next.size || next.size > maxMeshImageBytes)) {
        file = undefined;
        fault = "file";
      }
      image = file && URL.createObjectURL(file);
      emit();
    },
    configure(next: string) {
      if (pending) return;
      if (meshFormats.includes(next as Format)) format = next as Format;
      else if (sizes.includes(next)) size = next;
      else return;
      if (file) clearResult();
      emit();
    },
    async run(model: string) {
      if (pending || !file || model !== active || !sizes.includes(size)) return;
      clearResult();
      pending = true;
      emit();
      const start = performance.now();
      try {
        const input = file;
        const base64 = await new Promise<string>((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve(String(reader.result).split(",")[1]);
          reader.onerror = () => reject(reader.error);
          reader.readAsDataURL(input);
        });
        const response = await fetch("/api/native/mesh", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ model, image: base64, pipeline: size, output_format: format })
        });
        if (response.status === 401) window.location.reload();
        if (!response.ok) {
          fault = response.status === 409 ? "busy" : "failed";
          return;
        }
        const blob = await response.blob();
        if (!blob.size) throw new Error("empty mesh");
        result = { model, blob, url: URL.createObjectURL(blob), format, size, ms: Math.round(performance.now() - start) };
      } catch {
        fault = "failed";
      } finally {
        pending = false;
        emit();
      }
    }
  };
})();
