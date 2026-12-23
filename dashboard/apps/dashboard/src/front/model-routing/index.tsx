import { useEffect, useId, useState } from "react";
import type { KeyboardEvent } from "react";
import type { ModelRoutes } from "dashboard_domain/common";
import { t } from "../i18n";
import { ClassifierCatalog } from "../classifier-catalog";
import { RSC } from "./resource";

const categories = [
  { id: "llm", label: RSC.ROUTES_TAB_LLM_TEXT, apis: ["openai", "anthropic", "responses"] },
  { id: "embedding", label: RSC.ROUTES_TAB_EMBEDDING_TEXT, apis: ["embeddings"] },
  { id: "classifier", label: RSC.ROUTES_TAB_CLASSIFIER_TEXT, apis: ["decisions", "systemone"] },
  { id: "tts", label: RSC.ROUTES_TAB_TTS_TEXT, apis: ["speech"] },
  { id: "asr", label: RSC.ROUTES_TAB_ASR_TEXT, apis: ["transcriptions"] },
  { id: "image", label: RSC.ROUTES_TAB_IMAGE_TEXT, apis: ["images"] },
  { id: "mesh", label: RSC.ROUTES_TAB_MESH_TEXT, apis: ["mesh"] },
  { id: "video", label: RSC.ROUTES_TAB_VIDEO_TEXT, apis: ["videos"] },
] as const;

type Category = typeof categories[number];
type Model = ModelRoutes["models"][number];

function matches(model: Model, category: Category) {
  return category.apis.some(api => model.apis.includes(api));
}

function currentCategory() {
  return categories.find(category => location.hash === `#overview/${category.id}`)?.id ?? "llm";
}

export function ModelRouting({ routes, pending }: { routes?: ModelRoutes; pending: boolean }) {
  const baseId = useId();
  const [active, setActive] = useState(currentCategory);
  useEffect(() => {
    const sync = () => setActive(currentCategory());
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
  }, []);

  function selectTab(id: Category["id"]) {
    history.replaceState(history.state, "", id === "llm" ? "#overview" : `#overview/${id}`);
    setActive(id);
  }
  const models = routes?.models ?? [];
  const unclassified = models.filter(model => !categories.some(category => matches(model, category)));
  const message = pending && !routes ? RSC.ROUTES_STATE_LOADING_STATUS
    : !routes || routes.state === "unavailable" ? RSC.ROUTES_STATE_UNAVAILABLE_MESSAGE
    : routes.state === "unverified" ? RSC.ROUTES_STATE_UNVERIFIED_MESSAGE
    : undefined;

  function moveTab(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const backward = getComputedStyle(event.currentTarget).direction === "rtl" ? "ArrowRight" : "ArrowLeft";
    const forward = backward === "ArrowLeft" ? "ArrowRight" : "ArrowLeft";
    const last = categories.length - 1;
    const target = event.key === "Home" ? 0 : event.key === "End" ? last
      : event.key === backward ? (index + last) % categories.length
      : event.key === forward ? (index + 1) % categories.length : undefined;
    if (target === undefined) return;
    event.preventDefault();
    const next = categories[target].id;
    selectTab(next);
    event.currentTarget.ownerDocument.getElementById(`${baseId}-tab-${next}`)?.focus();
  }

  return (
    <section className="process-section" aria-labelledby={`${baseId}-title`}>
      <div className="section-heading"><h2 id={`${baseId}-title`}>{t[RSC.ROUTES_SECTION_TITLE_TEXT]}</h2></div>
      <div className="model-tabs" role="tablist" aria-labelledby={`${baseId}-title`}>
        {categories.map(({ id, label }, index) => <button key={id} type="button" role="tab" id={`${baseId}-tab-${id}`}
          aria-selected={active === id} aria-controls={`${baseId}-panel-${id}`} tabIndex={active === id ? 0 : -1}
          onClick={() => selectTab(id)} onKeyDown={event => moveTab(event, index)}>{t[label]}</button>)}
      </div>
      {message && <p className="notice" role="status">{t[message]}</p>}
      {unclassified.length > 0 && <p className="notice" role="status">{t[RSC.ROUTES_STATE_UNCLASSIFIED_MESSAGE]}{" "}
        <code>{unclassified.map(model => model.id).join(", ")}</code>
      </p>}
      {categories.map(category => <div key={category.id} role="tabpanel" id={`${baseId}-panel-${category.id}`}
        aria-labelledby={`${baseId}-tab-${category.id}`} hidden={active !== category.id} tabIndex={0}>
        {active === category.id && <>
          {active === "llm" && routes?.features && <div className="routing-features">
            <section className="model-route-header">
              <h3>{t[RSC.ROUTES_FEATURE_AUTO_TEXT]}</h3>
              {routes.features.auto ? <span className="model-apis">
                {routes.features.auto.mode && <code>{routes.features.auto.mode}</code>}
                <code>{routes.features.auto.baseline}</code>
                <code>{routes.features.auto.economy}</code>
                {routes.features.auto.classifier && <code>{routes.features.auto.classifier}</code>}
              </span> : <span className="pill quiet">{t[RSC.ROUTES_FEATURE_UNSET_STATUS]}</span>}
            </section>
          </div>}
          {active === "mesh" && models.some(model => matches(model, category)) && <a className="mesh-test-link" href="#checks/mesh">{t[RSC.ROUTES_MESH_TEST_BUTTON]}</a>}
          {active === "classifier" && <ClassifierCatalog loadedOnly />}
          <ModelCards models={models.filter(model => matches(model, category))}
            showEmpty={!message && active !== "classifier"} />
        </>}
      </div>)}
    </section>
  );
}

function ModelCards({ models, showEmpty }: { models: Model[]; showEmpty: boolean }) {
  const baseId = useId();
  if (models.length === 0) {
    return showEmpty ? <p className="notice" role="status">{t[RSC.ROUTES_STATE_EMPTY_MESSAGE]}</p> : null;
  }
  return <div className="model-routing">
    {models.map((model, index) => {
      const heading = `${baseId}-${index}`;
      return <article className="model-route" key={model.id} aria-labelledby={heading}>
        <div className="model-route-header">
          <h3 id={heading}><code>{model.id}</code></h3>
          {model.apis.length > 0 && <span className="model-apis">
            {model.apis.map(api => <code key={api}>{api}</code>)}
          </span>}
        </div>
        {model.bindings && <div className="model-route-table" tabIndex={0} role="region" aria-labelledby={heading}>
          <table aria-labelledby={heading}>
            <thead><tr>
              <th scope="col">{t[RSC.ROUTES_BINDING_BACKEND_TEXT]}</th>
              <th scope="col">{t[RSC.ROUTES_BINDING_MODEL_TEXT]}</th>
              <th scope="col">{t[RSC.ROUTES_BINDING_PRIORITY_TEXT]}</th>
              <th scope="col">{t[RSC.ROUTES_BINDING_STATUS_TEXT]}</th>
            </tr></thead>
            <tbody>{model.bindings.map(binding => {
              const label = binding.available === null ? RSC.ROUTES_BACKEND_UNKNOWN_STATUS
                : binding.available ? RSC.ROUTES_BACKEND_AVAILABLE_STATUS : RSC.ROUTES_BACKEND_UNAVAILABLE_STATUS;
              return <tr key={`${binding.backend}:${binding.model}`}>
                <th scope="row"><code>{binding.backend}</code></th>
                <td><code>{binding.model}</code></td>
                <td><code>{binding.priority}</code></td>
                <td><span className={`pill ${binding.available ? "good" : "quiet"}`}><i aria-hidden="true" />{t[label]}</span></td>
              </tr>;
            })}</tbody>
          </table>
        </div>}
      </article>;
    })}
  </div>;
}
