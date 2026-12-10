import { useState } from "react";
import { Plus, Server } from "lucide-react";
import { settingsModel } from "dashboard_domain/front";
import { Button } from "../../components/ui/button";
import { t } from "../../i18n";
import { BackendEditor } from "./editor";
import { RSC } from "./resource";
import "./styles.css";

export function Backends({ busy }: { busy: boolean }) {
  const { draft } = settingsModel.read();
  const [selected, setSelected] = useState<string | null>();
  const [dirtyRevision, setDirtyRevision] = useState<string>();
  if (!draft) return null;
  const { backends, revision } = draft.base;
  const ids = Object.keys(backends).sort();
  const id = selected === null || (selected !== undefined && Object.hasOwn(backends, selected))
    ? selected : ids[0] ?? null;
  const dirty = dirtyRevision === revision;

  function select(next: string | null) {
    if (id === next || (dirty && !window.confirm(t[RSC.EDIT_BACKENDS_DISCARD_MESSAGE]))) return;
    settingsModel.clearFeedback();
    setDirtyRevision(undefined);
    setSelected(next);
  }

  return <div className="backend-manager">
    <section className="backend-directory" aria-labelledby="backend-list-title">
      <div className="section-heading">
        <h2 id="backend-list-title">{t[RSC.EDIT_BACKENDS_LIST_TEXT]}</h2>
        <Button type="button" variant="outline" size="sm" disabled={busy || id === null} onClick={() => select(null)}>
          <Plus size={14} aria-hidden="true" />{t[RSC.EDIT_BACKENDS_ADD_BUTTON]}
        </Button>
      </div>
      {ids.length ? <ul className="backend-list" aria-labelledby="backend-list-title">
        {ids.map(name => <li key={name}>
          <button type="button" aria-current={name === id ? "true" : undefined} aria-label={name} disabled={busy}
            onClick={() => select(name)}>
            <Server size={16} aria-hidden="true" />
            <span><strong><bdi>{name}</bdi></strong><span title={backends[name].base_url} dir="ltr">{backends[name].base_url}</span></span>
          </button>
        </li>)}
      </ul> : <p className="backend-empty">{t[RSC.EDIT_BACKENDS_EMPTY_MESSAGE]}</p>}
    </section>
    <BackendEditor key={JSON.stringify([revision, id])} id={id} backend={id === null ? undefined : backends[id]}
      busy={busy} dirty={dirty} lastBackend={ids.length === 1} onDirty={() => setDirtyRevision(revision)}
      onApplied={next => { setDirtyRevision(undefined); setSelected(next); }} />
  </div>;
}
