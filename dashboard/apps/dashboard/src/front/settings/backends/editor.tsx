import { useRef, useState, type FormEvent } from "react";
import { backendApis, type BackendAuthScheme, type BackendSettings } from "dashboard_domain/common";
import { settingsModel } from "dashboard_domain/front";
import { Button } from "../../components/ui/button";
import { t } from "../../i18n";
import { RSC as Shared } from "../resource";
import { RSC } from "./resource";

const emptyBackend: BackendSettings = { base_url: "", apis: ["openai"], capacity: 1 };
const authOptions = {
  none: RSC.EDIT_BACKENDS_AUTH_NONE_TEXT,
  auto: RSC.EDIT_BACKENDS_AUTH_AUTO_TEXT,
  bearer: RSC.EDIT_BACKENDS_AUTH_BEARER_TEXT,
  x_api_key: RSC.EDIT_BACKENDS_AUTH_KEY_TEXT,
};

type Props = {
  id: string | null;
  backend?: BackendSettings;
  busy: boolean;
  dirty: boolean;
  lastBackend: boolean;
  onDirty: () => void;
  onApplied: (id: string | undefined) => void;
};

export function BackendEditor({ id, backend = emptyBackend, busy, dirty, lastBackend, onDirty, onApplied }: Props) {
  const initialScheme = backend.auth?.scheme ?? "none";
  const [scheme, setScheme] = useState(initialScheme === "x-api-key" ? "x_api_key" : initialScheme);
  const [headers, setHeaders] = useState(() => Object.entries(backend.headers ?? {}).map(([name, value], key) => ({ key, name, value })));
  const headerKey = useRef(headers.length);
  const [error, setError] = useState<RSC>();
  const references = id === null ? [] : settingsModel.backendReferences(id);
  const heading = id ?? t[RSC.EDIT_BACKENDS_NEW_TEXT];
  const capacity = backend.capacity ?? 64;
  const cooldown = backend.cooldown_ms ?? 3000;

  function changed() {
    setError(undefined);
    settingsModel.clearFeedback();
    onDirty();
  }

  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    const name = id ?? String(data.get("id")).trim();
    if (!name || new TextEncoder().encode(name).length > 512 || /\p{Cc}/u.test(name)) {
      setError(RSC.EDIT_BACKENDS_ID_ALERT);
      return;
    }
    const baseUrl = String(data.get("base_url"));
    const url = URL.parse(baseUrl);
    if (!url || !["http:", "https:"].includes(url.protocol) || !url.hostname || url.username || url.password || /[?#]/.test(baseUrl)) {
      setError(RSC.EDIT_BACKENDS_URL_ALERT);
      return;
    }
    const apis = data.getAll("apis").map(String);
    if (apis.length === 0) { setError(RSC.EDIT_BACKENDS_API_ALERT); return; }
    const health = String(data.get("health_path"));
    const queue = String(data.get("queue_path"));
    if ([health, queue].some(path => path && (!path.startsWith("/") || path.startsWith("//") || /[?#]/.test(path)))) {
      setError(RSC.EDIT_BACKENDS_PATH_ALERT);
      return;
    }
    const headerNames = data.getAll("header_name").map(String);
    const headerValues = data.getAll("header_value").map(String);
    if (headerNames.some(header => !/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(header)) || new Set(headerNames).size !== headerNames.length) {
      setError(RSC.EDIT_BACKENDS_HEADER_ALERT);
      return;
    }

    const next: BackendSettings = {
      ...backend,
      base_url: baseUrl,
      apis: [...new Set([...backend.apis, ...apis])].filter(api => apis.includes(api)),
    };
    const newCapacity = Number(data.get("capacity"));
    const newCooldown = Number(data.get("cooldown_ms"));
    if (!Number.isSafeInteger(newCapacity) || !Number.isSafeInteger(newCooldown)) {
      setError(RSC.EDIT_BACKENDS_NUMBER_ALERT);
      return;
    }
    if (newCapacity !== capacity) next.capacity = newCapacity;
    if (newCooldown !== cooldown) next.cooldown_ms = newCooldown;
    if (health !== (backend.health_path ?? "")) next.health_path = health || null;
    if (queue !== (backend.queue_path ?? "")) next.queue_path = queue || null;
    if (backend.headers || headerNames.length) next.headers = Object.fromEntries(headerNames.map((header, i) => [header, headerValues[i]]));
    const env = scheme === "none" ? null : String(data.get("auth_env"));
    if (scheme !== "none" && !env) { setError(RSC.EDIT_BACKENDS_ENV_ALERT); return; }
    const authScheme = scheme === "x_api_key" && initialScheme === "x-api-key" ? initialScheme : scheme;
    if (authScheme !== initialScheme || env !== (backend.auth?.env ?? null)) {
      next.auth = { scheme: authScheme, ...(env ? { env } : {}) };
    }
    if (await settingsModel.saveBackend(name, next, id === null)) onApplied(name);
  }

  async function remove() {
    if (id === null || !window.confirm(t[RSC.EDIT_BACKENDS_DELETE_MESSAGE].replace("{id}", () => id))) return;
    if (await settingsModel.saveBackend(id, null)) onApplied(undefined);
  }

  return <form className="settings-card backend-editor" aria-labelledby="backend-editor-title" onChange={changed}
    onSubmit={event => void save(event)}>
    <h2 id="backend-editor-title"><bdi>{heading}</bdi></h2>
    <fieldset className="backend-editor-fields" disabled={busy}>
      {id === null && <label>{t[RSC.EDIT_BACKENDS_NAME_LABEL]}<input name="id" required dir="auto" autoComplete="off" autoFocus /></label>}
      <label>{t[RSC.EDIT_BACKENDS_URL_LABEL]}<input name="base_url" type="url" dir="ltr" required defaultValue={backend.base_url} spellCheck={false} /></label>
      <fieldset className="backend-api-options">
        <legend>{t[RSC.EDIT_BACKENDS_API_LABEL]}</legend>
        <div>{[...new Set([...backendApis, ...backend.apis])].map(api => <label key={api} className="checkbox">
          <input name="apis" type="checkbox" value={api} defaultChecked={backend.apis.includes(api)} /><code>{api}</code>
        </label>)}</div>
      </fieldset>
      <div className="settings-fields backend-pair">
        <label>{t[RSC.EDIT_BACKENDS_CAPACITY_LABEL]}<input name="capacity" type="number" min="1" step="1" required defaultValue={capacity} /></label>
        <label>{t[RSC.EDIT_BACKENDS_COOLDOWN_LABEL]}<input name="cooldown_ms" type="number" min="0" step="1" required defaultValue={cooldown} /></label>
      </div>
      <div className="settings-fields backend-pair">
        <label>{t[RSC.EDIT_BACKENDS_AUTH_LABEL]}<select value={scheme} onChange={event => setScheme(event.target.value as Exclude<BackendAuthScheme, "x-api-key">)}>
          {Object.entries(authOptions).map(([value, label]) => <option key={value} value={value}>{t[label]}</option>)}
        </select></label>
        <div hidden={scheme === "none"}><label>{t[RSC.EDIT_BACKENDS_ENV_LABEL]}
          <input name="auth_env" dir="ltr" spellCheck={false} autoComplete="off" required={scheme !== "none"}
            disabled={scheme === "none"} defaultValue={backend.auth?.env ?? ""} />
        </label></div>
      </div>
      <details open={Boolean(backend.health_path || backend.queue_path || Object.keys(backend.headers ?? {}).length)}>
        <summary>{t[RSC.EDIT_BACKENDS_ADVANCED_TEXT]}</summary>
        <div className="settings-fields backend-pair">
          <label>{t[RSC.EDIT_BACKENDS_HEALTH_LABEL]}<input name="health_path" dir="ltr" spellCheck={false} defaultValue={backend.health_path ?? ""} /></label>
          <label>{t[RSC.EDIT_BACKENDS_QUEUE_LABEL]}<input name="queue_path" dir="ltr" spellCheck={false} defaultValue={backend.queue_path ?? ""} /></label>
        </div>
        <fieldset className="backend-headers">
          <legend>{t[RSC.EDIT_BACKENDS_HEADERS_LABEL]}</legend>
          {headers.map(({ key, name, value }) => <div className="backend-header" key={key}>
            <label>{t[RSC.EDIT_BACKENDS_HEADER_NAME_LABEL]}<input name="header_name" dir="ltr" spellCheck={false} defaultValue={name} /></label>
            <label>{t[RSC.EDIT_BACKENDS_HEADER_VALUE_LABEL]}<input name="header_value" dir="ltr" spellCheck={false} defaultValue={value} /></label>
            <Button type="button" variant="outline" onClick={() => { setHeaders(headers.filter(row => row.key !== key)); changed(); }}>
              {t[RSC.EDIT_BACKENDS_HEADER_REMOVE_BUTTON]}
            </Button>
          </div>)}
          <Button type="button" variant="outline" size="sm" onClick={() => {
            setHeaders([...headers, { key: headerKey.current++, name: "", value: "" }]); changed();
          }}>{t[RSC.EDIT_BACKENDS_HEADER_ADD_BUTTON]}</Button>
        </fieldset>
      </details>
      {references.length > 0 && <section className="backend-references" aria-labelledby="backend-references-title">
        <h3 id="backend-references-title">{t[RSC.EDIT_BACKENDS_MODELS_TEXT]}</h3>
        <ul>{references.map(model => <li key={model}><code>{model}</code></li>)}</ul>
        <p>{t[RSC.EDIT_BACKENDS_IN_USE_MESSAGE]}</p>
      </section>}
      {error && <p className="notice notice-error" role="alert">{t[error]}</p>}
      <div className="backend-footer">
        {id !== null && <Button type="button" className="backend-delete" variant="outline" disabled={lastBackend || references.length > 0}
          onClick={() => void remove()}>{t[RSC.EDIT_BACKENDS_REMOVE_BUTTON]}</Button>}
        <Button type="submit" disabled={id !== null && !dirty}>{t[Shared.EDIT_PAGE_SAVE_BUTTON]}</Button>
      </div>
    </fieldset>
  </form>;
}
