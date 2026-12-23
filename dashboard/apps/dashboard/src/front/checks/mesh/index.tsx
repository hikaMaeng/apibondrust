import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Download, ImagePlus, RotateCcw } from "lucide-react";
import { meshFormats, meshModel } from "dashboard_domain/front";
import { Button } from "../../components/ui/button";
import { t } from "../../i18n";
import { RSC } from "./resource";
import "./styles.css";

export function MeshFields({ disabled }: { disabled: boolean }) {
  useSyncExternalStore(meshModel.subscribe, meshModel.version);
  const { file, image, size, sizes, format, fault } = meshModel.read();
  return <>
    <label htmlFor="mesh-file">{t[RSC.CHECKS_MESH_FILE_LABEL]}</label>
    <label className="mesh-upload">
      {image ? <img src={image} alt="" /> : <ImagePlus size={26} aria-hidden="true" />}
      <span>{file?.name ?? t[RSC.CHECKS_MESH_CHOOSE_BUTTON]}</span>
      <input id="mesh-file" type="file" accept="image/png,image/jpeg" disabled={disabled}
        aria-invalid={fault === "file"} aria-describedby="mesh-limit"
        onChange={event => { meshModel.select(event.currentTarget.files?.[0]); event.currentTarget.value = ""; }} />
    </label>
    <p id="mesh-limit" role={fault === "file" ? "alert" : undefined} className={fault === "file" ? "notice-error" : "test-path"}>
      {t[RSC.CHECKS_MESH_LIMIT_MESSAGE]}
    </p>
    <div className="mesh-options">
      <label>{t[RSC.CHECKS_MESH_SIZE_LABEL]}
        <select value={size} disabled={disabled} onChange={event => meshModel.configure(event.target.value)}>
          {sizes.map(value => <option key={value}>{value}</option>)}
        </select>
      </label>
      <label>{t[RSC.CHECKS_MESH_FORMAT_LABEL]}
        <select value={format} disabled={disabled} onChange={event => meshModel.configure(event.target.value)}>
          {meshFormats.map(value => <option key={value} value={value}>{value.toUpperCase()}</option>)}
        </select>
      </label>
    </div>
    <p className="test-path">{t[RSC.CHECKS_MESH_FORMAT_MESSAGE]}</p>
  </>;
}

function Viewer({ blob }: { blob: Blob }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const reset = useRef<() => void>(undefined);
  const [state, setState] = useState<"loading" | "ready" | "failed">("loading");
  useEffect(() => {
    let disposed = false;
    let release: (() => void) | undefined;
    void import("./viewer").then(async ({ preview }) => {
      if (disposed) return;
      const scene = await preview(canvas.current!, blob);
      if (disposed) return scene.dispose();
      reset.current = scene.reset;
      release = scene.dispose;
      setState("ready");
    }).catch(() => { if (!disposed) setState("failed"); });
    return () => { disposed = true; release?.(); };
  }, [blob]);
  if (state === "failed") return <p>{t[RSC.CHECKS_MESH_PREVIEW_ALERT]}</p>;
  return <div className="mesh-viewer">
    <canvas ref={canvas} aria-label={t[RSC.CHECKS_MESH_VIEW_LABEL]} role="img" />
    {state === "ready" ? <div className="mesh-tools"><span>{t[RSC.CHECKS_MESH_DRAG_MESSAGE]}</span>
      <Button size="sm" variant="outline" onClick={() => reset.current?.()}>
        <RotateCcw size={13} aria-hidden="true" />{t[RSC.CHECKS_MESH_RESET_BUTTON]}
      </Button>
    </div> : <p>{t[RSC.CHECKS_MESH_LOADING_STATUS]}</p>}
  </div>;
}

export function MeshResult() {
  useSyncExternalStore(meshModel.subscribe, meshModel.version);
  const { pending, result, fault } = meshModel.read();
  if (pending) return <p>{t[RSC.CHECKS_MESH_RUNNING_STATUS]}</p>;
  if (fault && fault !== "file") return <p className="notice-error">{t[fault === "busy"
    ? RSC.CHECKS_MESH_BUSY_ALERT : RSC.CHECKS_MESH_ERROR_ALERT]}</p>;
  if (!result) return <p>{t[RSC.CHECKS_MESH_EMPTY_MESSAGE]}</p>;
  return <div className="mesh-result">
    <div className="mesh-tools">
      <span className="pill good"><i aria-hidden="true" />{t[RSC.CHECKS_MESH_DONE_STATUS]}</span>
      <code dir="ltr">{result.model} · {result.format.toUpperCase()} · {result.size} · {(result.blob.size / 1048576).toFixed(1)} MiB · {(result.ms / 1000).toFixed(2)} s</code>
    </div>
    {result.format === "glb" && <Viewer key={result.url} blob={result.blob} />}
    <Button asChild variant="outline"><a href={result.url} download={result.model + "-" + result.size + "." + result.format}>
      <Download size={15} aria-hidden="true" />{t[RSC.CHECKS_MESH_DOWNLOAD_BUTTON]} {result.format.toUpperCase()}
    </a></Button>
  </div>;
}
