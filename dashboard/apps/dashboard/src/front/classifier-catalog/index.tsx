import { useEffect, useSyncExternalStore } from "react";
import { classifierModel } from "dashboard_domain/front";
import { Button } from "../components/ui/button";
import { t } from "../i18n";
import { RSC } from "./resource";

export function ClassifierCatalog({ loadedOnly = false }: { loadedOnly?: boolean }) {
  const { data, failed } = useSyncExternalStore(classifierModel.subscribe, classifierModel.read);
  useEffect(() => {
    void classifierModel.refresh();
    const timer = setInterval(() => void classifierModel.refresh(), 30_000);
    return () => clearInterval(timer);
  }, []);
  const unavailable = data?.sources.filter(source => !source.available) ?? [];
  const rows = (data?.models ?? []).filter(row => !loadedOnly || row.load === "loaded");
  const message = failed || data?.state === "unverified" ? RSC.CLASSIFIER_STATE_UNKNOWN_MESSAGE
    : !data ? RSC.CLASSIFIER_STATE_LOADING_MESSAGE
    : rows.length === 0 && unavailable.length === 0
      ? (loadedOnly ? RSC.CLASSIFIER_STATE_NO_LOADED_MESSAGE : RSC.CLASSIFIER_STATE_EMPTY_MESSAGE)
      : undefined;
  return <section className="model-route classifier-catalog" aria-labelledby="classifier-catalog-title">
    <div className="model-route-header">
      <h3 id="classifier-catalog-title">{t[loadedOnly ? RSC.CLASSIFIER_CATALOG_LOADED_TEXT : RSC.CLASSIFIER_CATALOG_TITLE_TEXT]}</h3>
      <Button variant="outline" size="sm" className="catalog-refresh" onClick={() => void classifierModel.refresh()}>
        {t[RSC.CLASSIFIER_CATALOG_REFRESH_BUTTON]}
      </Button>
    </div>
    {message && <p role="status" className="catalog-message">{t[message]}</p>}
    {rows.length > 0 && <div className="model-route-table">
      <table aria-labelledby="classifier-catalog-title">
        <thead><tr>
          <th scope="col">{t[RSC.CLASSIFIER_COLUMNS_MODEL_TEXT]}</th>
          <th scope="col">{t[RSC.CLASSIFIER_COLUMNS_UPSTREAM_TEXT]}</th>
          <th scope="col">{t[RSC.CLASSIFIER_COLUMNS_LOAD_TEXT]}</th>
          <th scope="col">{t[RSC.CLASSIFIER_COLUMNS_MAPPING_TEXT]}</th>
        </tr></thead>
        <tbody>{rows.map(row => <tr key={JSON.stringify([row.source, row.model])}>
          <th scope="row"><code>{row.model}</code></th>
          <td><code>{row.source}</code></td>
          <td><span className={`pill ${row.load === "loaded" ? "good" : "quiet"}`}>{t[row.load === "loaded" ?
            RSC.CLASSIFIER_LOAD_READY_STATUS : row.load === "unloaded" ? RSC.CLASSIFIER_LOAD_UNLOADED_STATUS :
            RSC.CLASSIFIER_LOAD_UNKNOWN_STATUS]}</span></td>
          <td>{row.direct || row.automatic ? <span className="model-apis">
            {row.direct && <><code>/v1/systemone</code><code>/v1/decisions</code></>}
            {row.automatic && <code>auto</code>}
          </span> : <span className="pill quiet">{t[RSC.CLASSIFIER_MAPPING_NONE_STATUS]}</span>}</td>
        </tr>)}</tbody>
      </table>
    </div>}
    {unavailable.length > 0 && <p className="catalog-message">
      {t[RSC.CLASSIFIER_SOURCE_UNAVAILABLE_MESSAGE]} {unavailable.map(item => <code key={item.source}>{item.source}</code>)}
    </p>}
  </section>;
}
