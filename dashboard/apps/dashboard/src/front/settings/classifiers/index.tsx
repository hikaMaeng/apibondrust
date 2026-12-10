import { settingsModel } from "dashboard_domain/front";
import { Button } from "../../components/ui/button";
import { t } from "../../i18n";
import { RSC } from "../resource";

export function ClassifierSettings({ busy }: { busy: boolean }) {
  const { draft } = settingsModel.read();
  if (!draft) return null;
  return <fieldset className="settings-card" disabled={busy}>
    <legend>{t[RSC.EDIT_CLASSIFIER_TITLE_TEXT]}</legend>
    <div className="settings-fields">
      <label>{t[RSC.EDIT_CLASSIFIER_AUTO_LABEL]}<textarea className="json-editor" rows={8} spellCheck={false}
        value={draft.autoText} onChange={event => settingsModel.edit({ autoText: event.target.value })} /></label>
      <label>{t[RSC.EDIT_CLASSIFIER_DECISIONS_LABEL]}<textarea className="json-editor" rows={8} spellCheck={false}
        value={draft.decisionsText} onChange={event => settingsModel.edit({ decisionsText: event.target.value })} /></label>
    </div>
    <div className="actions"><Button onClick={() => void settingsModel.save("classifiers")}>{t[RSC.EDIT_PAGE_SAVE_BUTTON]}</Button></div>
  </fieldset>;
}
