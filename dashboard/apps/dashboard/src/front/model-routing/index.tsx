import { useId } from "react";
import { groupModels } from "dashboard_domain/front";
import { ModelTabs } from "../model-tabs";
import type { ModelRoutes } from "dashboard_domain/common";
import { t } from "../i18n";
import { ClassifierCatalog } from "../classifier-catalog";
import { RSC } from "./resource";

type Model = ModelRoutes["models"][number];

export function ModelRouting({ routes, pending }: { routes?: ModelRoutes; pending: boolean }) {
  const title = useId();
  const groups = groupModels(routes?.models ?? [], model => model.apis);
  const message = pending && !routes ? RSC.ROUTES_STATE_LOADING_STATUS
    : !routes || routes.state === "unavailable" ? RSC.ROUTES_STATE_UNAVAILABLE_MESSAGE
    : routes.state === "unverified" ? RSC.ROUTES_STATE_UNVERIFIED_MESSAGE
    : undefined;

  return (
    <section className="process-section" aria-labelledby={title}>
      <div className="section-heading"><h2 id={title}>{t[RSC.ROUTES_SECTION_TITLE_TEXT]}</h2></div>
      <ModelTabs page="overview" labelledBy={title}>{active => <>
        {message && <p className="notice" role="status">{t[message]}</p>}
        {groups.other.length > 0 && <p className="notice" role="status">{t[RSC.ROUTES_STATE_UNCLASSIFIED_MESSAGE]}{" "}
          <code>{groups.other.map(model => model.id).join(", ")}</code>
        </p>}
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
        {active === "mesh" && groups.mesh.length > 0 && <a className="mesh-test-link" href="#checks/mesh">{t[RSC.ROUTES_MESH_TEST_BUTTON]}</a>}
        {active === "classifier" && <ClassifierCatalog loadedOnly />}
        <ModelCards models={groups[active]}
          showEmpty={!message && active !== "classifier"} />
      </>}</ModelTabs>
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
