import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Activity, CircuitBoard, RefreshCw, RotateCcw, Server, Workflow } from "lucide-react";
import { nativeApi, statusModel } from "dashboard_domain/front";
import type { ComponentName } from "dashboard_domain/common";
import { Button } from "../components/ui/button";
import { language, t } from "../i18n";
import { RSC } from "./resource";
import { ModelRouting } from "../model-routing";

const roles = {
  gateway: { icon: Workflow, label: RSC.OPS_COMPONENT_GATEWAY_TEXT },
  worker: { icon: CircuitBoard, label: RSC.OPS_COMPONENT_WORKER_TEXT },
  server: { icon: Server, label: RSC.OPS_COMPONENT_SERVER_TEXT }
} as const;
const componentNames = Object.keys(roles) as ComponentName[];
const time = new Intl.DateTimeFormat(language, { timeStyle: "medium" });
const loadedEntry = new URL(import.meta.url).pathname.split("/").pop();

export function Overview() {
  const status = useSyncExternalStore(statusModel.subscribe, statusModel.read);
  const confirmation = useRef<HTMLDialogElement>(null);
  const [submitting, setSubmitting] = useState(false);
  const [failure, setFailure] = useState(false);
  const data = status.data;
  const updateAvailable = data?.dashboardEntry && loadedEntry !== data.dashboardEntry;
  const restart = data?.restart;
  const restarting = restart?.state === "running";
  useEffect(() => {
    void statusModel.refresh();
    const timer = window.setInterval(() => void statusModel.refresh(), restarting ? 1500 : 5000);
    return () => window.clearInterval(timer);
  }, [restarting]);

  const running = data?.components?.filter(component => component.pid !== null).length;
  const ready = running === 3 && data?.gateway.http === 200 && Boolean(data.gateway.observed);
  const state = restarting ? RSC.OPS_STATE_RESTARTING_STATUS : status.pending ? RSC.OPS_STATE_LOADING_STATUS
    : ready ? RSC.OPS_STATE_READY_STATUS : status.error ? RSC.OPS_STATE_DISCONNECTED_STATUS
    : !data?.components ? RSC.OPS_STATE_UNAVAILABLE_STATUS : RSC.OPS_STATE_DEGRADED_STATUS;
  const restartNote = failure ? RSC.OPS_RESTART_FAILED_ALERT
    : restart?.state === "failed" ? (restart.error === "drain_timeout"
      ? RSC.OPS_RESTART_DRAIN_ALERT : RSC.OPS_RESTART_FAILED_ALERT)
    : restart?.state === "succeeded" ? RSC.OPS_RESTART_SUCCESS_STATUS
    : restarting ? RSC.OPS_RESTART_PENDING_STATUS : undefined;
  const unknown = "—";

  async function restartServices() {
    confirmation.current?.close();
    setSubmitting(true);
    setFailure(false);
    try {
      await nativeApi.restart();
    } catch {
      setFailure(true);
    } finally {
      await statusModel.refresh();
      setSubmitting(false);
    }
  }

  return (
    <div className="surface">
      <div className="page-heading">
        <div>
          <h1>{t[RSC.OPS_OVERVIEW_TITLE_TEXT]}</h1>
          <p>{t[RSC.OPS_OVERVIEW_SUBTITLE_TEXT]}</p>
        </div>
        <div className="actions">
          <Button variant="outline" onClick={() => void statusModel.refresh()}>
            <RefreshCw size={15} aria-hidden="true" />{t[RSC.OPS_OVERVIEW_REFRESH_BUTTON]}
          </Button>
          <Button disabled={!data?.components || restarting || submitting}
            onClick={() => confirmation.current?.showModal()}>
            <RotateCcw size={15} aria-hidden="true" />{t[RSC.OPS_RESTART_OPEN_BUTTON]}
          </Button>
        </div>
      </div>

      {updateAvailable && <div className="notice section-heading" role="status">
        <span>{t[RSC.OPS_OVERVIEW_UPDATE_MESSAGE]}</span>
        <Button variant="outline" size="sm" onClick={() => location.reload()}>
          {t[RSC.OPS_OVERVIEW_RELOAD_BUTTON]}
        </Button>
      </div>}

      <section className="system-panel" aria-labelledby="system-title">
        <div className="system-heading">
          <div className="system-icon"><Activity size={19} aria-hidden="true" /></div>
          <div><h2 id="system-title">{t[RSC.OPS_SYSTEM_TITLE_TEXT]}</h2>
            <p>{t[RSC.OPS_SYSTEM_HOST_TEXT]}</p></div>
          <span role="status" className={`pill ${ready ? "good" : "quiet"}`}><i aria-hidden="true" />{t[state]}</span>
        </div>
        <dl className="metrics">
          <div><dt>{t[RSC.OPS_METRIC_PROCESSES_TEXT]}</dt><dd>{running === undefined ? unknown : `${running} / 3`}</dd></div>
          <div><dt>{t[RSC.OPS_METRIC_HEALTH_TEXT]}</dt><dd>{data?.gateway.http ?? unknown}</dd></div>
          <div><dt>{t[RSC.OPS_METRIC_ACTIVE_TEXT]}</dt><dd>{data?.requests?.active ?? unknown}</dd></div>
          <div><dt>{t[RSC.OPS_METRIC_QUEUED_TEXT]}</dt><dd>{data?.requests?.queued ?? unknown}</dd></div>
        </dl>
      </section>

      <section aria-labelledby="process-title" className="process-section">
        <div className="section-heading">
          <h2 id="process-title">{t[RSC.OPS_COMPONENT_TITLE_TEXT]}</h2>
          {status.updated && <span>{t[RSC.OPS_OVERVIEW_UPDATED_TEXT]} <time dateTime={status.updated.toISOString()}>{time.format(status.updated)}</time></span>}
        </div>
        <div className="table-scroll">
          <table>
            <thead><tr>
              <th scope="col">{t[RSC.OPS_COMPONENT_NAME_TEXT]}</th>
              <th scope="col">{t[RSC.OPS_COMPONENT_STATE_TEXT]}</th>
              <th scope="col">{t[RSC.OPS_COMPONENT_PID_TEXT]}</th>
              <th scope="col">{t[RSC.OPS_COMPONENT_PORT_TEXT]}</th>
              <th scope="col">{t[RSC.OPS_COMPONENT_RELEASE_TEXT]}</th>
            </tr></thead>
            <tbody>{componentNames.map(name => {
              const component = data?.components?.find(item => item.name === name);
              const role = roles[name];
              const label = !component ? RSC.OPS_STATE_UNKNOWN_STATUS
                : component.pid ? RSC.OPS_STATE_RUNNING_STATUS : RSC.OPS_STATE_STOPPED_STATUS;
              return <tr key={name}>
                <th scope="row"><span className="process-name"><role.icon aria-hidden="true" size={16} />{t[role.label]}</span></th>
                <td><span className={`pill ${component?.pid ? "good" : "quiet"}`}><i aria-hidden="true" />{t[label]}</span></td>
                <td><code>{component?.pid ?? unknown}</code></td>
                <td><code>{component?.port ?? unknown}</code></td>
                <td><code>{component?.release ?? unknown}</code></td>
              </tr>;
            })}</tbody>
          </table>
        </div>
      </section>

      {restartNote && <p className={`notice ${failure || restart?.state === "failed" ? "notice-error" : ""}`} role="status">{t[restartNote]}</p>}
      {status.error && <p className="notice notice-error" role="alert">{t[RSC.OPS_STATE_BRIDGE_ALERT]}</p>}

      <ModelRouting routes={data?.modelRoutes} pending={status.pending} />

      <dialog className="confirmation" ref={confirmation} aria-labelledby="restart-title">
        <form method="dialog">
          <h2 id="restart-title">{t[RSC.OPS_RESTART_TITLE_TEXT]}</h2>
          <p>{t[RSC.OPS_RESTART_CONFIRM_MESSAGE]}</p>
          <div className="actions">
            <Button autoFocus variant="outline">{t[RSC.OPS_RESTART_CANCEL_BUTTON]}</Button>
            <Button type="button" onClick={() => void restartServices()}>
              {t[RSC.OPS_RESTART_CONFIRM_BUTTON]}
            </Button>
          </div>
        </form>
      </dialog>
    </div>
  );
}
