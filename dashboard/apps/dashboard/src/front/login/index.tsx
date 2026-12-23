import { useEffect, useState, type ReactNode } from "react";
import { Hexagon, LogOut } from "lucide-react";
import { Button } from "../components/ui/button";
import { t } from "../i18n";
import { RSC as Shell } from "../resource";
import { RSC } from "./resource";
import "./styles.css";

async function auth(action: "login" | "logout" | "session", fields?: FormData) {
  const response = await fetch(`/api/native/auth/${action}`, action === "session" ? { cache: "no-store" } : {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify(fields ? Object.fromEntries(fields) : {})
  });
  if (response.status === 401) throw RSC.APP_LOGIN_INVALID_ALERT;
  if (response.status === 429) throw RSC.APP_LOGIN_WAIT_ALERT;
  if (!response.ok) throw RSC.APP_LOGIN_UNAVAILABLE_ALERT;
  return (await response.json()).authenticated === true;
}

export function Logout() {
  const [failed, setFailed] = useState(false);
  return <>
    {failed && <span role="alert">{t[RSC.APP_LOGIN_UNAVAILABLE_ALERT]}</span>}
    <Button size="sm" variant="outline" className="sign-out" onClick={() => {
      void auth("logout").then(() => location.reload(), () => setFailed(true));
    }}><LogOut size={14} aria-hidden="true" />{t[RSC.APP_LOGIN_LOGOUT_BUTTON]}</Button>
  </>;
}

export function Session({ children }: { children: ReactNode }) {
  const [signedIn, setSignedIn] = useState<boolean>();
  const [error, setError] = useState<RSC>();
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    void auth("session").then(setSignedIn, () => setError(RSC.APP_LOGIN_UNAVAILABLE_ALERT));
    const restore = (event: PageTransitionEvent) => { if (event.persisted) location.reload(); };
    window.addEventListener("pageshow", restore);
    return () => window.removeEventListener("pageshow", restore);
  }, []);
  if (signedIn) return children;
  return <main className="sign-in">
    <div>
      <div className="brand"><span className="brand-icon"><Hexagon size={18} aria-hidden="true" /></span>{t[Shell.APP_BRAND_NAME_TEXT]}</div>
      {signedIn === undefined ? error
        ? <div role="alert">{t[error]} <Button onClick={() => location.reload()}>{t[RSC.APP_LOGIN_RETRY_BUTTON]}</Button></div>
        : <p role="status">{t[RSC.APP_LOGIN_LOADING_STATUS]}</p>
      : <form className="settings-card" onSubmit={async event => {
        event.preventDefault();
        setBusy(true);
        setError(undefined);
        try {
          setSignedIn(await auth("login", new FormData(event.currentTarget)));
        } catch (reason) {
          setError(typeof reason === "string" ? reason as RSC : RSC.APP_LOGIN_UNAVAILABLE_ALERT);
        } finally {
          setBusy(false);
        }
      }}>
        <h1>{t[RSC.APP_LOGIN_TITLE_TEXT]}</h1>
        <label>{t[RSC.APP_LOGIN_USER_LABEL]}<input autoComplete="username" name="username" required /></label>
        <label>{t[RSC.APP_LOGIN_PASSWORD_LABEL]}<input type="password" autoComplete="current-password" name="password" required /></label>
        {error && <div role="alert" className="notice-error">{t[error]}</div>}
        <Button type="submit" disabled={busy}>{t[RSC.APP_LOGIN_SUBMIT_BUTTON]}</Button>
      </form>}
    </div>
  </main>;
}
