import { useState } from "react";
import type { Binding } from "dashboard_domain/common";
import { settingsModel } from "dashboard_domain/front";
import { Button } from "../../components/ui/button";
import { t } from "../../i18n";
import { RSC } from "../resource";

const blankBinding: Binding = { backend: "", model: "" };
const capabilities = ["tools", "image_input", "image_output", "audio_input", "audio_output", "file_input", "structured_output"];

export function Models({ busy }: { busy: boolean }) {
  const draft = settingsModel.read().draft;
  const [selected, setSelected] = useState("");
  const [newName, setNewName] = useState("");
  if (!draft) return null;
  const aliases = Object.keys(draft.models).sort();
  const alias = Object.hasOwn(draft.models, selected) ? selected : aliases[0];
  const model = alias ? draft.models[alias] : undefined;
  const names = Object.keys(draft.base.backends).sort();

  function editBinding(index: number, value: Binding | null) {
    if (!model) return;
    const rows = [...model.backends];
    if (value) rows[index] = value;
    else rows.splice(index, 1);
    settingsModel.changeModel(alias, { ...model, backends: rows });
  }

  function nameModel(old?: string) {
    const name = newName.trim();
    if (settingsModel.renameModel(old, name)) {
      setSelected(name);
      setNewName("");
    }
  }

  return <fieldset className="settings-card" disabled={busy}>
    <legend>{t[RSC.EDIT_MODELS_TITLE_TEXT]}</legend>
    <div className="settings-fields">
      <label>{t[RSC.EDIT_MODELS_SELECTED_LABEL]}
        <select value={alias ?? ""} onChange={event => setSelected(event.target.value)}>
          {aliases.length === 0 && <option value="">{t[RSC.EDIT_MODELS_EMPTY_TEXT]}</option>}
          {aliases.map(name => <option key={name}>{name}</option>)}
        </select>
      </label>
      <label>{t[RSC.EDIT_MODELS_NAME_LABEL]}<input value={newName} onChange={event => setNewName(event.target.value)} /></label>
    </div>
    <div className="settings-actions">
      <Button variant="outline" disabled={!newName.trim()} onClick={() => nameModel()}>{t[RSC.EDIT_MODELS_ADD_BUTTON]}</Button>
      <Button variant="outline" disabled={!alias || !newName.trim()} onClick={() => nameModel(alias)}>{t[RSC.EDIT_MODELS_RENAME_BUTTON]}</Button>
      <Button variant="outline" disabled={!alias} onClick={() => settingsModel.removeModel(alias)}>{t[RSC.EDIT_MODELS_DELETE_BUTTON]}</Button>
    </div>
    {model && <>
      <label className="checkbox"><input type="checkbox" checked={Boolean(model.allow_raw)}
        onChange={event => settingsModel.changeModel(alias, { ...model, allow_raw: event.target.checked })} />{t[RSC.EDIT_MODELS_RAW_LABEL]}</label>
      {model.backends.map((binding, index) => <div className="edit-binding" key={index}>
        <label>{t[RSC.EDIT_NODE_NAME_LABEL]}<select value={binding.backend}
          onChange={event => editBinding(index, { ...binding, backend: event.target.value })}>
          <option value="">{t[RSC.EDIT_NODE_SELECT_TEXT]}</option>
          {[...new Set([binding.backend, ...names])].filter(Boolean).map(name => <option key={name}>{name}</option>)}
        </select></label>
        <label>{t[RSC.EDIT_NODE_MODEL_LABEL]}<input value={binding.model}
          onChange={event => editBinding(index, { ...binding, model: event.target.value })} /></label>
        <label>{t[RSC.EDIT_NODE_PRIORITY_LABEL]}<input type="number" step="1" value={binding.priority ?? ""}
          onChange={event => editBinding(index, { ...binding, priority: event.target.value === "" ? undefined : Number(event.target.value) })} /></label>
        <Button variant="outline" onClick={() => editBinding(index, null)}>{t[RSC.EDIT_NODE_REMOVE_BUTTON]}</Button>
        <details className="binding-capabilities">
          <summary>{t[RSC.EDIT_NODE_CAPABILITIES_TEXT]}</summary>
          <label className="checkbox"><input type="checkbox" checked={binding.capabilities !== undefined}
            onChange={event => editBinding(index, { ...binding, capabilities: event.target.checked ? [] : undefined })} />{t[RSC.EDIT_NODE_CAPABILITIES_LABEL]}</label>
          {binding.capabilities !== undefined && <div className="settings-actions">
            {[...new Set([...capabilities, ...binding.capabilities])].map(capability => <label className="checkbox" key={capability}>
              <input type="checkbox" checked={binding.capabilities?.includes(capability)}
                onChange={event => editBinding(index, { ...binding, capabilities: event.target.checked
                  ? [...(binding.capabilities ?? []), capability] : binding.capabilities?.filter(item => item !== capability) })} />
              <code>{capability}</code>
            </label>)}
          </div>}
        </details>
      </div>)}
      <div className="settings-actions"><Button variant="outline" onClick={() => editBinding(model.backends.length, blankBinding)}>
        {t[RSC.EDIT_NODE_ADD_BUTTON]}</Button></div>
    </>}
    <div className="actions"><Button onClick={() => void settingsModel.save("models")}>{t[RSC.EDIT_PAGE_SAVE_BUTTON]}</Button></div>
  </fieldset>;
}
