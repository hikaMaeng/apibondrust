import { useState } from "react";
import { Plus, X } from "lucide-react";
import type { ImageProfile } from "dashboard_domain/common";
import { Button } from "../../components/ui/button";
import { t } from "../../i18n";
import { RSC } from "./resource";
import "./styles.css";

const styles: Record<string, RSC> = {
  animation: RSC.CHECKS_IMAGE_ANIMATION_TEXT, emoji: RSC.CHECKS_IMAGE_EMOJI_TEXT,
  sketch: RSC.CHECKS_IMAGE_SKETCH_TEXT, illustration: RSC.CHECKS_IMAGE_ILLUSTRATION_TEXT,
  "messages-background": RSC.CHECKS_IMAGE_BACKGROUND_TEXT
};

export const imageErrors = {
  dimensions: RSC.CHECKS_IMAGE_DIMENSIONS_ALERT, pixels: RSC.CHECKS_IMAGE_PIXELS_ALERT,
  seed: RSC.CHECKS_IMAGE_SEED_ALERT, adapters: RSC.CHECKS_IMAGE_ADAPTERS_ALERT
};

function StudioFields() {
  const [lossy, setLossy] = useState(false);
  const [off, setOff] = useState(false);
  const [rows, setRows] = useState<number[]>([]);
  return <>
    <label>{t[RSC.CHECKS_IMAGE_FORMAT_LABEL]}
      <select name="output_format" onChange={e => setLossy(["webp", "jpeg"].includes(e.target.value))}>
        <option value="">{t[RSC.CHECKS_IMAGE_DEFAULT_TEXT]}</option>
        {["png", "jpeg", "webp"].map(value => <option key={value} value={value}>{value.toUpperCase()}</option>)}
      </select>
    </label>
    {lossy ? <label>{t[RSC.CHECKS_IMAGE_QUALITY_LABEL]}
      <input name="output_compression" type="number" min={0} max={100} placeholder="0–100" />
    </label> : <label>{t[RSC.CHECKS_IMAGE_RESPONSE_LABEL]}
      <select name="response_format">
        {["b64_json", "url"].map(value => <option key={value} value={value}>{value}</option>)}
      </select>
    </label>}
    <details className="image-wide">
      <summary>{t[RSC.CHECKS_IMAGE_MORE_TEXT]}</summary>
      <label className="checkbox"><input type="checkbox" name="noLoras" checked={off}
        onChange={e => setOff(e.target.checked)} />{t[RSC.CHECKS_IMAGE_OFF_LABEL]}</label>
      {!off && rows.map((id, i) => <div key={id} className="image-adapter">
        <label>{t[RSC.CHECKS_IMAGE_ADAPTER_LABEL]} {i + 1}<input name="loraId" required maxLength={512} /></label>
        <label>{t[RSC.CHECKS_IMAGE_WEIGHT_LABEL]} {i + 1}
          <input type="number" name="weight" min={0} max={2} step="any" placeholder="1.0" /></label>
        <Button variant="outline" type="button" aria-label={t[RSC.CHECKS_IMAGE_REMOVE_BUTTON] + " " + (i + 1)}
          onClick={() => setRows(rows.filter(key => key !== id))}><X size={15} /></Button>
      </div>)}
      {!off && rows.length < 8 && <Button type="button" variant="outline" size="sm"
        onClick={() => setRows([...rows, (rows.at(-1) ?? 0) + 1])}>
        <Plus size={14} />{t[RSC.CHECKS_IMAGE_ADD_BUTTON]}</Button>}
      <label>{t[RSC.CHECKS_IMAGE_USER_LABEL]}<input name="user" maxLength={200} /></label>
    </details>
  </>;
}

export function ImageFields({ profile, disabled, error, clearError }: {
  profile: ImageProfile; disabled: boolean; error?: string; clearError: () => void;
}) {
  const [noNegative, setNoNegative] = useState(false);
  const defaults = t[RSC.CHECKS_IMAGE_DEFAULT_TEXT];
  const mac = profile.kind === "mac";
  return <fieldset className="image-options" disabled={disabled} onChange={clearError} onClick={clearError}>
    {profile.kind === "apple" ? <label>{t[RSC.CHECKS_IMAGE_STYLE_LABEL]}
      <select name="style">
        <option value="">{defaults}</option>
        {profile.styles.map(style => <option key={style} value={style}>{t[styles[style]] ?? style}</option>)}
      </select>
    </label> : <>
      <label className="image-wide">{t[RSC.CHECKS_IMAGE_NEGATIVE_LABEL]}
        <textarea name="negative_prompt" maxLength={1200} rows={2} disabled={noNegative} />
      </label>
      {!mac && <label className="checkbox image-wide">
        <input type="checkbox" name="noNegative" checked={noNegative} onChange={e => setNoNegative(e.target.checked)} />
        {t[RSC.CHECKS_IMAGE_NONE_LABEL]}
      </label>}
      <label>{t[RSC.CHECKS_IMAGE_WIDTH_LABEL]}
        <input name="width" type="number" min={256} max={2048} step={16} placeholder={defaults} aria-describedby="size-hint" />
      </label>
      <label>{t[RSC.CHECKS_IMAGE_HEIGHT_LABEL]}
        <input name="height" type="number" min={256} max={2048} step={16} placeholder={defaults} aria-describedby="size-hint" />
      </label>
      <p className="image-wide" id="size-hint">{t[RSC.CHECKS_IMAGE_SIZE_MESSAGE]}</p>
      <label>{t[RSC.CHECKS_IMAGE_STEPS_LABEL]}
        <input name="steps" type="number" min={1} max={100} placeholder="1–100" />
      </label>
      <label>{t[mac ? RSC.CHECKS_IMAGE_CFG_LABEL : RSC.CHECKS_IMAGE_GUIDANCE_LABEL]}
        <input name={mac ? "cfg_scale" : "guidance"} type="number" min={0} max={profile.maxGuidance}
          step="any" placeholder={`0–${profile.maxGuidance}`} />
      </label>
      <label>{t[RSC.CHECKS_IMAGE_SEED_LABEL]}
        <input name="seed" maxLength={19} dir="ltr" placeholder={t[RSC.CHECKS_IMAGE_RANDOM_TEXT]} />
      </label>
      {mac && <label>{t[RSC.CHECKS_IMAGE_SAMPLER_LABEL]}
        <select name="sampler">
          <option value="">{defaults}</option>
          {profile.samplers.map(sampler => <option key={sampler}>{sampler}</option>)}
        </select>
      </label>}
    </>}
    {profile.maxImages > 1 && <label>{t[RSC.CHECKS_IMAGE_COUNT_LABEL]}
      <input name="n" type="number" min={1} max={profile.maxImages} placeholder={`1–${profile.maxImages}`} />
    </label>}
    {profile.kind === "unsloth" && <StudioFields />}
    {error && <p role="alert" className="notice-error image-wide">{t[error]}
      {error === RSC.CHECKS_IMAGE_SEED_ALERT && profile.kind !== "apple" && ` ${profile.maxSeed}`}</p>}
  </fieldset>;
}
