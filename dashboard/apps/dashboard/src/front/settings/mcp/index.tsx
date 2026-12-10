import type { ToolProfiles } from "dashboard_domain/common";
import { settingsModel } from "dashboard_domain/front";
import { Button } from "../../components/ui/button";
import { t } from "../../i18n";
import { RSC } from "../resource";

export function Tools({ tools, busy }: { tools?: ToolProfiles; busy: boolean }) {
  const profile = settingsModel.read().profile;
  return <section className="settings-card" aria-labelledby="tools-title">
    <h2 id="tools-title">{t[RSC.EDIT_TOOLS_TITLE_TEXT]}</h2>
    <p>{t[RSC.EDIT_TOOLS_LOCATION_MESSAGE]}</p>
    {tools?.state === "unavailable" && <p>{t[RSC.EDIT_TOOLS_UNAVAILABLE_MESSAGE]}</p>}
    {tools?.profiles.map(row => <article className="tool-definition" key={row.model}>
      <div className="tool-heading"><div><h3><code>{row.model}</code></h3>
        <p><code>{row.file}</code></p></div>
        <span className="pill quiet">{t[row.state === "missing" ? RSC.EDIT_TOOLS_MISSING_STATUS
          : row.state === "invalid" ? RSC.EDIT_TOOLS_INVALID_STATUS : RSC.EDIT_TOOLS_DEFINED_STATUS]}</span>
        {<Button variant="outline" disabled={busy} onClick={() => void settingsModel.profile(row.model)}>{t[RSC.EDIT_TOOLS_OPEN_BUTTON]}</Button>}
      </div>
      {row.servers.length > 0 && <ul className="tool-list">{row.servers.map(server => <li key={server.name}>
        <code>{server.name}</code><code>{server.transport ?? "—"}</code><code>{server.target ?? "—"}</code>
        <span className={`pill ${server.enabled ? "good" : "quiet"}`}>{t[server.enabled ? RSC.EDIT_TOOLS_ENABLED_STATUS : RSC.EDIT_TOOLS_DISABLED_STATUS]}</span>
      </li>)}</ul>}
      {profile?.model === row.model && <fieldset disabled={busy} className="profile-edit">
        <label>{t[RSC.EDIT_TOOLS_PROFILE_LABEL]}<textarea className="json-editor" rows={9} spellCheck={false}
          value={profile.text} onChange={event => settingsModel.editProfile(event.target.value)} /></label>
        <div className="actions">
          <Button variant="outline" disabled={profile.base.text === null || profile.remove}
            onClick={() => settingsModel.editProfile(null)}>{t[RSC.EDIT_TOOLS_REMOVE_BUTTON]}</Button>
          <Button onClick={() => void settingsModel.saveProfile()}>{t[RSC.EDIT_PAGE_SAVE_BUTTON]}</Button>
        </div>
      </fieldset>}
    </article>)}
    <p>{t[RSC.EDIT_TOOLS_SCOPE_MESSAGE]}</p>
  </section>;
}
