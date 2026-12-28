import { useEffect, useId, useState, useSyncExternalStore } from "react";
import type { ModelTelemetry, TelemetryPoint } from "dashboard_domain/common";
import { groupStatistics, statusModel, telemetryModel } from "dashboard_domain/front";
import { Button } from "../components/ui/button";
import { ModelTabs } from "../model-tabs";
import { language, t } from "../i18n";
import { RSC } from "./resource";
import "./styles.css";

const integer = new Intl.NumberFormat(language);
const decimal = new Intl.NumberFormat(language, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const percent = new Intl.NumberFormat(language, { style: "percent", maximumFractionDigits: 1 });
const millis = new Intl.NumberFormat(language, { style: "unit", unit: "millisecond", unitDisplay: "short" });
const clock = new Intl.DateTimeFormat(language, { hour: "2-digit", minute: "2-digit" });
const collectionClock = new Intl.DateTimeFormat(language, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const hourAxis = new Intl.DateTimeFormat(language, { month: "numeric", day: "numeric", hour: "numeric" });
const utcDate = new Intl.DateTimeFormat(language, { month: "short", day: "numeric", timeZone: "UTC" });

function value(n: number | null, format: Intl.NumberFormat) {
  return n == null ? t[RSC.OPS_STATISTICS_MISSING_TEXT] : format.format(n);
}

function Chart({ label, points, field, format }: {
  label: string;
  points: TelemetryPoint[];
  field: "firstP50" | "outputRate";
  format: Intl.NumberFormat;
}) {
  const samples = points.flatMap(point => point[field] ?? []);
  const max = Math.max(1, ...samples);
  let afterGap = true;
  const marks = points.flatMap((point, index) => {
    const n = point[field];
    if (n == null) {
      afterGap = true;
      return [];
    }
    const x = 4 + 352 * index / (points.length - 1);
    const y = 90 - 80 * n / max;
    const command = afterGap ? "M" : "L";
    afterGap = false;
    return [{ x, y, command }];
  });
  const intervals = [points[0], points[Math.floor(points.length / 2)], points.at(-1)];
  const timeFormat = points.length === 24 ? hourAxis : clock;
  return <figure className={"statistics-chart statistics-chart-" + field}>
    <figcaption>{label}</figcaption>
    {marks.length ? <>
      <div className="statistics-chart-plot">
        <div className="statistics-chart-scale"><span>{format.format(max)}</span><span>{format.format(0)}</span></div>
        <svg viewBox="0 0 360 100" preserveAspectRatio="none" role="img" aria-label={label}>
          <path className="statistics-gridline" d="M0,10H360 M0,50H360 M0,90H360" />
          <path className="statistics-trace" d={marks.map(mark => mark.command + mark.x + "," + mark.y).join(" ")} />
          {marks.filter((mark, i) => mark.command === "M" && marks[i + 1]?.command !== "L")
            .map(mark => <circle key={mark.x} cx={mark.x} cy={mark.y} r="2.2" />)}
        </svg>
      </div>
      <div className="statistics-chart-times">
        {intervals.map(point => point && <time key={point.at} dateTime={new Date(point.at).toISOString()}>{timeFormat.format(point.at)}</time>)}
      </div>
    </> : <p>{t[RSC.OPS_STATISTICS_MISSING_TEXT]}</p>}
  </figure>;
}

function ModelDetail({ model, period }: { model: ModelTelemetry; period: "hour" | "day" }) {
  const title = useId();
  const { summary, points, backends } = model[period];
  const healthy = summary.successRate == null ? undefined : summary.successRate >= 0.99;
  return <section className="statistics-detail" aria-labelledby={title}>
    <div className="statistics-model-heading">
      <h2 id={title}>{model.model}</h2>
      <span data-healthy={healthy}>{t[RSC.OPS_STATISTICS_SUCCESS_TEXT]} {value(summary.successRate, percent)}</span>
    </div>
    <dl className="statistics-metrics">
      <div><dt>{t[RSC.OPS_STATISTICS_SPEED_TEXT]}</dt>
        <dd>{value(summary.outputRate, decimal)} {summary.outputRate != null && <small>{t[RSC.OPS_STATISTICS_UNIT_TEXT]}</small>}</dd></div>
      <div><dt>{t[RSC.OPS_STATISTICS_TODAY_TEXT]}</dt><dd>{value(model.todayOutputTokens, integer)}</dd></div>
      <div><dt>{t[RSC.OPS_STATISTICS_FIRST_TEXT]}</dt><dd>{value(summary.firstP50, millis)} <small>/ {value(summary.firstP90, millis)}</small></dd></div>
      <div><dt>{t[RSC.OPS_STATISTICS_COMPLETION_TEXT]}</dt><dd>{value(summary.durationP50, millis)} <small>/ {value(summary.durationP90, millis)}</small></dd></div>
    </dl>
    <div className="statistics-counts">
      <span>{t[RSC.OPS_STATISTICS_REQUESTS_TEXT]} <strong>{integer.format(summary.requests)}</strong></span>
      <span>{t[RSC.OPS_STATISTICS_FAILURES_TEXT]} <strong>{integer.format(summary.failures)}</strong></span>
      <span>{t[RSC.OPS_STATISTICS_CLIENT_TEXT]} <strong>{integer.format(summary.clientErrors)}</strong></span>
      <span>{t[RSC.OPS_STATISTICS_CANCELLED_TEXT]} <strong>{integer.format(summary.cancelled)}</strong></span>
      <span>{t[RSC.OPS_STATISTICS_COVERAGE_TEXT]} <strong>{integer.format(summary.tokenSamples)} / {integer.format(summary.successes)}</strong></span>
    </div>
    {summary.requests > 0 && <div className="statistics-charts">
      <Chart label={t[RSC.OPS_STATISTICS_SPEED_TEXT]} points={points} field="outputRate" format={decimal} />
      <Chart label={t[RSC.OPS_STATISTICS_FIRSTTREND_TEXT]} points={points} field="firstP50" format={millis} />
    </div>}
    <figure className="statistics-history">
      <figcaption>{t[RSC.OPS_STATISTICS_HISTORY_TEXT]} <strong>{value(model.historySuccessRate, percent)}</strong></figcaption>
      <ol aria-label={t[RSC.OPS_STATISTICS_HISTORY_TEXT]}>
        {model.history.map(({ at, successRate, requests }) => {
          const state = successRate == null ? "empty" : successRate >= 0.99 ? "healthy" : successRate >= 0.95 ? "degraded" : "failed";
          const label = utcDate.format(at) + " · " + value(successRate, percent) + " · " + integer.format(requests);
          return <li key={at} data-state={state} title={label} aria-label={label} />;
        })}
      </ol>
      <div className="statistics-history-dates">
        <span>{utcDate.format(model.history[0].at)}</span><span>{utcDate.format(model.history.at(-1)?.at)}</span>
      </div>
    </figure>
    {backends.length > 0 && <div className="table-scroll">
      <table aria-label={t[RSC.OPS_STATISTICS_BACKEND_TEXT]}>
        <thead><tr>
          <th scope="col">{t[RSC.OPS_STATISTICS_BACKEND_TEXT]}</th>
          <th scope="col">{t[RSC.OPS_STATISTICS_REQUESTS_TEXT]}</th>
          <th scope="col">{t[RSC.OPS_STATISTICS_SUCCESS_TEXT]}</th>
          <th scope="col">{t[RSC.OPS_STATISTICS_SPEED_TEXT]}</th>
        </tr></thead>
        <tbody>{backends.map(item => <tr key={item.backend ?? ""}>
          <th scope="row">{item.backend ?? t[RSC.OPS_STATISTICS_UNKNOWN_TEXT]}</th>
          <td>{integer.format(item.requests)}</td>
          <td>{value(item.successRate, percent)}</td>
          <td>{value(item.outputRate, decimal)}</td>
        </tr>)}</tbody>
      </table>
    </div>}
  </section>;
}

export function Statistics() {
  const title = useId();
  const state = useSyncExternalStore(telemetryModel.subscribe, telemetryModel.read);
  const status = useSyncExternalStore(statusModel.subscribe, statusModel.read);
  const [period, setPeriod] = useState<"hour" | "day">("hour");
  useEffect(() => {
    function refresh() {
      void telemetryModel.refresh();
      void statusModel.refresh();
    }
    refresh();
    const timer = window.setInterval(refresh, 15_000);
    return () => window.clearInterval(timer);
  }, []);
  const models = state.data?.models ?? [];
  const routes = status.data?.modelRoutes;
  const lastPoll = state.data?.lastPoll;
  const unavailable = state.error || state.data?.available === false;

  function list(items: ModelTelemetry[]) {
    return <div className="statistics-list">
      {items.map(model => <ModelDetail key={model.model} model={model} period={period} />)}
      <p className="statistics-note">{t[RSC.OPS_STATISTICS_MEASUREMENT_MESSAGE]}</p>
    </div>;
  }

  let content;
  if (!state.data || status.pending) {
    if (!unavailable) content = <p className="statistics-feedback" role="status">{t[RSC.OPS_STATISTICS_LOADING_STATUS]}</p>;
  } else if (!models.length) {
    if (!unavailable) content = <p className="statistics-feedback" role="status">{t[RSC.OPS_STATISTICS_EMPTY_MESSAGE]}</p>;
  } else if (!routes || routes.state === "unavailable" || !routes.models.some(route => route.apis.length)) {
    content = <>
      <p className="notice" role="status">{t[RSC.ROUTES_STATE_UNAVAILABLE_MESSAGE]}</p>
      {list(models)}
    </>;
  } else {
    const groups = groupStatistics(models, routes);
    content = <ModelTabs page="statistics" labelledBy={title} showOther={groups.other.length > 0}>
      {id => groups[id].length ? list(groups[id]) : <p className="notice" role="status">{t[RSC.ROUTES_STATE_EMPTY_MESSAGE]}</p>}
    </ModelTabs>;
  }

  return <div className="surface statistics">
    <div className="page-heading">
      <div><h1 id={title}>{t[RSC.OPS_STATISTICS_TITLE_TEXT]}</h1>
        {lastPoll != null && <p>{t[RSC.OPS_STATISTICS_UPDATED_TEXT]} <time dateTime={new Date(lastPoll).toISOString()}>{collectionClock.format(lastPoll)}</time></p>}
      </div>
      {models.length > 0 && <div className="statistics-period" role="group" aria-label={t[RSC.OPS_STATISTICS_PERIOD_LABEL]}>
        <Button variant="outline" aria-pressed={period === "hour"} onClick={() => setPeriod("hour")}>{t[RSC.OPS_STATISTICS_HOUR_BUTTON]}</Button>
        <Button variant="outline" aria-pressed={period === "day"} onClick={() => setPeriod("day")}>{t[RSC.OPS_STATISTICS_DAY_BUTTON]}</Button>
      </div>}
    </div>
    {unavailable && <p className="statistics-feedback" role="alert">{t[RSC.OPS_STATISTICS_UNAVAILABLE_ALERT]}</p>}
    {content}
  </div>;
}
