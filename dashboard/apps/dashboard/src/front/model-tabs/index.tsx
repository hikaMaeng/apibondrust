import { useEffect, useId, useState, type KeyboardEvent, type ReactNode } from "react";
import { modelCategories, type ModelCategory } from "dashboard_domain/front";
import { t } from "../i18n";
import { RSC } from "./resource";

const labels: Record<ModelCategory, RSC> = {
  llm: RSC.ROUTES_TAB_LLM_TEXT,
  embedding: RSC.ROUTES_TAB_EMBEDDING_TEXT,
  classifier: RSC.ROUTES_TAB_CLASSIFIER_TEXT,
  tts: RSC.ROUTES_TAB_TTS_TEXT,
  asr: RSC.ROUTES_TAB_ASR_TEXT,
  image: RSC.ROUTES_TAB_IMAGE_TEXT,
  mesh: RSC.ROUTES_TAB_MESH_TEXT,
  video: RSC.ROUTES_TAB_VIDEO_TEXT,
  other: RSC.ROUTES_TAB_OTHER_TEXT,
};

export function ModelTabs({ page, labelledBy, showOther, children }: {
  page: "overview" | "statistics";
  labelledBy: string;
  showOther?: boolean;
  children: (id: ModelCategory) => ReactNode;
}) {
  const baseId = useId();
  const ids: ModelCategory[] = showOther ? [...modelCategories, "other"] : modelCategories;
  const [hash, setHash] = useState(() => location.hash);
  const active = ids.find(id => hash === `#${page}/${id}`) ?? "llm";
  useEffect(() => {
    const sync = () => setHash(location.hash);
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
  }, []);

  function selectTab(id: ModelCategory) {
    const next = id === "llm" ? `#${page}` : `#${page}/${id}`;
    history.replaceState(history.state, "", next);
    setHash(next);
  }

  function moveTab(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const backward = getComputedStyle(event.currentTarget).direction === "rtl" ? "ArrowRight" : "ArrowLeft";
    const forward = backward === "ArrowLeft" ? "ArrowRight" : "ArrowLeft";
    const last = ids.length - 1;
    const target = event.key === "Home" ? 0 : event.key === "End" ? last
      : event.key === backward ? (index + last) % ids.length
      : event.key === forward ? (index + 1) % ids.length : undefined;
    if (target === undefined) return;
    event.preventDefault();
    const next = ids[target];
    selectTab(next);
    event.currentTarget.ownerDocument.getElementById(`${baseId}-tab-${next}`)?.focus();
  }

  return <>
    <div className="model-tabs" role="tablist" aria-labelledby={labelledBy}>
      {ids.map((id, index) => <button key={id} type="button" role="tab" id={`${baseId}-tab-${id}`}
        aria-selected={active === id} aria-controls={`${baseId}-panel-${id}`} tabIndex={active === id ? 0 : -1}
        onClick={() => selectTab(id)} onKeyDown={event => moveTab(event, index)}>{t[labels[id]]}</button>)}
    </div>
    {ids.map(id => <div key={id} role="tabpanel" id={`${baseId}-panel-${id}`}
      aria-labelledby={`${baseId}-tab-${id}`} hidden={active !== id} tabIndex={0}>
      {active === id && children(id)}
    </div>)}
  </>;
}
