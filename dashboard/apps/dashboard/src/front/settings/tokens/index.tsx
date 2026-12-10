import { useEffect, useState, useSyncExternalStore } from "react";
import { tokenModel } from "dashboard_domain/front";
import { Button } from "../../components/ui/button";
import { t } from "../../i18n";
import { RSC } from "./resource";
import "./styles.css";

function IssuedToken({ secret }: { secret: string }) {
  const [copy, setCopy] = useState<"done" | "failed">();
  return <section className="settings-card" aria-labelledby="issued-token">
    <h2 id="issued-token">{t[RSC.EDIT_TOKENS_ISSUED_TEXT]}</h2>
    <p id="issued-token-hint">{t[RSC.EDIT_TOKENS_ISSUED_MESSAGE]}</p>
    <label>
      {t[RSC.EDIT_TOKENS_SECRET_LABEL]}
      <input dir="ltr" readOnly value={secret} spellCheck={false} aria-describedby="issued-token-hint"
        onFocus={event => event.currentTarget.select()} />
    </label>
    <div className="settings-actions">
      <Button type="button" onClick={() => void navigator.clipboard.writeText(secret)
        .then(() => setCopy("done"), () => setCopy("failed"))}>{t[RSC.EDIT_TOKENS_COPY_BUTTON]}</Button>
      <Button type="button" variant="outline" onClick={tokenModel.dismiss}>{t[RSC.EDIT_TOKENS_DISMISS_BUTTON]}</Button>
    </div>
    {copy === "done" && <p role="status">{t[RSC.EDIT_TOKENS_COPIED_STATUS]}</p>}
    {copy === "failed" && <p role="alert">{t[RSC.EDIT_TOKENS_COPY_ALERT]}</p>}
  </section>;
}

function TokenList() {
  const { settings, issued, busy } = tokenModel.view;
  if (!settings) return null;
  return <>
    <section className="settings-card token-controls" aria-labelledby="token-server">
      <div>
        <h2 id="token-server">{t[RSC.EDIT_TOKENS_SERVER_TEXT]}</h2>
        <label className="checkbox">
          <input type="checkbox" id="token-auth" checked={settings.enabled} disabled={busy}
            onChange={event => void tokenModel.setEnabled(event.currentTarget.checked)} />
          <span>{t[RSC.EDIT_TOKENS_ENABLE_LABEL]}</span>
        </label>
      </div>
      <Button type="button" disabled={busy} onClick={() => void tokenModel.issue()}>{t[RSC.EDIT_TOKENS_ISSUE_BUTTON]}</Button>
    </section>
    {issued && <IssuedToken key={issued.id} secret={issued.secret} />}
    <section className="settings-card" aria-labelledby="token-list">
      <h2 id="token-list">{t[RSC.EDIT_TOKENS_LIST_TEXT]}</h2>
      {settings.tokens.length === 0 ? <p>{t[RSC.EDIT_TOKENS_EMPTY_MESSAGE]}</p> : <ul className="token-list" aria-labelledby="token-list">
        {settings.tokens.map(token => <li key={token.id} className="token-row" aria-labelledby={`token-${token.id}`}>
          <a id={`token-${token.id}`} href={`#tokens/${token.id}`}><code>{token.id}</code></a>
          <code className="token-header" dir="ltr">{token.header === "authorization" ? "Authorization" : token.header}</code>
          <Button type="button" variant="outline" disabled={busy}
            onClick={() => void tokenModel.remove(token.id)}>{t[RSC.EDIT_TOKENS_REMOVE_BUTTON]}</Button>
        </li>)}
      </ul>}
    </section>
  </>;
}

function TokenDetails({ id }: { id: string }) {
  const { settings, draft, busy } = tokenModel.view;
  if (!settings) return null;
  if (draft?.id !== id) return <p>{t[RSC.EDIT_TOKENS_MISSING_MESSAGE]}</p>;
  return <form className="settings-card" aria-labelledby="token-detail"
    onSubmit={event => { event.preventDefault(); void tokenModel.save(); }}>
    <h2 id="token-detail"><code>{id}</code></h2>
    <label>
      {t[RSC.EDIT_TOKENS_HEADER_LABEL]}
      <input dir="ltr" required maxLength={128} spellCheck={false} disabled={busy} value={draft.header}
        aria-describedby="token-header-hint" onChange={event => tokenModel.header(event.currentTarget.value)} />
    </label>
    <p id="token-header-hint">{t[RSC.EDIT_TOKENS_HEADER_MESSAGE]}</p>
    <fieldset className="token-models" disabled={busy}>
      <legend>{t[RSC.EDIT_TOKENS_MODELS_LABEL]}</legend>
      {settings.models.length === 0 && <p>{t[RSC.EDIT_TOKENS_MODELS_EMPTY_MESSAGE]}</p>}
      {settings.models.map(model => {
        const autoBlocked = model === "auto" && settings.auto_models?.some(id => draft.disabled_models.includes(id));
        return <label key={model} className="checkbox">
          <input type="checkbox" checked={!autoBlocked && !draft.disabled_models.includes(model)}
            disabled={autoBlocked} aria-describedby={autoBlocked ? "token-auto-hint" : undefined}
            onChange={event => tokenModel.model(model, event.currentTarget.checked)} />
          <span>{model}</span>
        </label>;
      })}
      {settings.auto_models?.some(id => draft.disabled_models.includes(id)) &&
        <p id="token-auto-hint">{t[RSC.EDIT_TOKENS_AUTO_MESSAGE]}</p>}
    </fieldset>
    <div className="settings-actions">
      <Button type="submit" disabled={busy}>{t[RSC.EDIT_TOKENS_SAVE_BUTTON]}</Button>
    </div>
  </form>;
}

const errors: Record<string, RSC> = {
  "invalid token header": RSC.EDIT_TOKENS_HEADER_ALERT,
  "token settings changed": RSC.EDIT_TOKENS_STALE_ALERT,
  "token limit reached": RSC.EDIT_TOKENS_LIMIT_ALERT
};

export function TokensPage() {
  useSyncExternalStore(tokenModel.subscribe, tokenModel.version, tokenModel.version);
  useEffect(() => {
    const select = () => tokenModel.open(location.hash.startsWith("#tokens/") ? location.hash.slice(8) : "");
    select();
    void tokenModel.refresh();
    window.addEventListener("hashchange", select);
    return () => {
      window.removeEventListener("hashchange", select);
      tokenModel.dismiss();
    };
  }, []);
  const { busy, error, saved, selection } = tokenModel.view;
  return <div className="surface settings-page">
    <div className="page-heading">
      <h1>{t[selection ? RSC.EDIT_TOKENS_DETAIL_TEXT : RSC.EDIT_TOKENS_TITLE_TEXT]}</h1>
      {selection && <a className="token-back" href="#tokens">{t[RSC.EDIT_TOKENS_BACK_BUTTON]}</a>}
    </div>
    {busy && <p className="notice" role="status">{t[RSC.EDIT_TOKENS_WORKING_STATUS]}</p>}
    {saved && <p className="notice" role="status">{t[RSC.EDIT_TOKENS_SAVED_STATUS]}</p>}
    {error && <div className="notice notice-error" role="alert">
      {t[Object.hasOwn(errors, error) ? errors[error] : RSC.EDIT_TOKENS_GENERIC_ALERT]}
      <div className="settings-actions">
        <Button type="button" variant="outline" onClick={() => void tokenModel.refresh()}>{t[RSC.EDIT_TOKENS_REFRESH_BUTTON]}</Button>
      </div>
    </div>}
    {selection ? <TokenDetails id={selection} /> : <TokenList />}
  </div>;
}
