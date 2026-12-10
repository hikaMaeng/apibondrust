import { useEffect, useSyncExternalStore } from "react";
import { classifierModel, settingsModel } from "dashboard_domain/front";
import { Button } from "../components/ui/button";
import { t } from "../i18n";
import { ClassifierCatalog } from "../classifier-catalog";
import { Backends } from "./backends";
import { RSC as BackendText } from "./backends/resource";
import { ClassifierSettings } from "./classifiers";
import { Models } from "./models";
import { Tools } from "./mcp";
import { RSC } from "./resource";

const errors: Record<string, RSC | BackendText> = {
  stale_settings: RSC.EDIT_ERROR_STALE_ALERT,
  duplicate_model: RSC.EDIT_ERROR_DUPLICATE_ALERT,
  duplicate_backend: BackendText.EDIT_BACKENDS_DUPLICATE_ALERT,
  backend_delete_blocked: BackendText.EDIT_BACKENDS_DELETE_ALERT,
  invalid_json: RSC.EDIT_ERROR_JSON_ALERT,
  invalid_profile: RSC.EDIT_ERROR_MCP_ALERT,
  native_validation_failed: RSC.EDIT_ERROR_NATIVE_ALERT,
  drain_timeout: RSC.EDIT_ERROR_DRAIN_ALERT,
  recovery_required: RSC.EDIT_ERROR_RECOVERY_ALERT,
};
const titles = {
  models: RSC.EDIT_MODELS_TITLE_TEXT,
  backends: RSC.EDIT_BACKENDS_TITLE_TEXT,
  classifiers: RSC.EDIT_CLASSIFIER_TITLE_TEXT,
  mcp: RSC.EDIT_TOOLS_TITLE_TEXT,
};

function SettingsPage({ scope }: { scope: keyof typeof titles }) {
  const view = useSyncExternalStore(settingsModel.subscribe, settingsModel.read);
  const busy = Boolean(view.busy);
  const loaded = scope === "mcp" ? Boolean(view.tools) : Boolean(view.draft);
  useEffect(() => {
    if (!loaded && !busy && !view.error) void settingsModel.open(scope);
  }, [scope, loaded, busy, view.error]);
  useEffect(() => {
    if (scope === "classifiers" && view.success) void classifierModel.refresh();
  }, [scope, view.success]);
  return <div className="surface settings-page">
    <div className="page-heading"><h1>{t[titles[scope]]}</h1></div>
    {busy && <p className="notice" role="status">{t[RSC.EDIT_PAGE_WORKING_STATUS]}</p>}
    {view.error && <div className="notice notice-error" role="alert">
      {t[Object.hasOwn(errors, view.error) ? errors[view.error] : RSC.EDIT_ERROR_GENERIC_ALERT]}
      {(view.error === "stale_settings" || !loaded) && <div className="settings-actions"><Button variant="outline"
        onClick={() => void settingsModel.open(scope, true)}>{t[RSC.EDIT_PAGE_REFRESH_BUTTON]}</Button></div>}
    </div>}
    {view.success && <p className="notice" role="status">{t[RSC.EDIT_PAGE_APPLIED_STATUS]}</p>}
    {scope === "models" && <Models busy={busy} />}
    {scope === "backends" && <Backends busy={busy} />}
    {scope === "classifiers" && <><ClassifierCatalog /><ClassifierSettings busy={busy} /></>}
    {scope === "mcp" && <Tools tools={view.tools} busy={busy} />}
  </div>;
}

export function ModelsPage() { return <SettingsPage scope="models" />; }
export function BackendsPage() { return <SettingsPage scope="backends" />; }
export function ClassifiersPage() { return <SettingsPage scope="classifiers" />; }
export function McpPage() { return <SettingsPage scope="mcp" />; }
