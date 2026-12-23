import { useEffect, useState } from "react";
import { t } from "../../../i18n";
import { RSC } from "./resource";
import "./styles.css";

type Usage = {
  available: boolean;
  tokens: { id: string; requests: number; successes: number; input: number | null; output: number | null;
    inputSamples: number; outputSamples: number }[];
};

export function TokenUsage() {
  const [data, setData] = useState<Usage>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    let timer: number;
    async function refresh() {
      try {
        const result = await fetch("/api/native/token-usage", { signal: controller.signal });
        if (result.status === 401) location.reload();
        if (!result.ok) throw new Error();
        setData(await result.json());
        setFailed(false);
      } catch {
        setFailed(true);
      } finally {
        if (!controller.signal.aborted) timer = window.setTimeout(refresh, 15_000);
      }
    }
    void refresh();
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, []);
  return <section className="settings-card token-usage" aria-labelledby="token-usage">
    <h2 id="token-usage">{t[RSC.EDIT_USAGE_TITLE_TEXT]}</h2>
    {(failed || data?.available === false) && <p role="alert">{t[RSC.EDIT_USAGE_FAILED_ALERT]}</p>}
    {data?.tokens.length === 0 && <p>{t[RSC.EDIT_USAGE_EMPTY_MESSAGE]}</p>}
    {!!data?.tokens.length && <>
      <p>{t[RSC.EDIT_USAGE_SAMPLES_MESSAGE]}</p>
      <table><thead><tr>{[RSC.EDIT_USAGE_ID_TEXT, RSC.EDIT_USAGE_COUNT_TEXT, RSC.EDIT_USAGE_OK_TEXT,
        RSC.EDIT_USAGE_INPUT_TEXT, RSC.EDIT_USAGE_OUTPUT_TEXT].map(key => <th key={key} scope="col">{t[key]}</th>)}</tr></thead>
        <tbody>{data.tokens.map(row => <tr key={row.id}>
          <th scope="row"><code dir="ltr">{row.id}</code></th>
          <td>{row.requests.toLocaleString()}</td><td>{row.successes.toLocaleString()}</td>
          <td>{row.input === null ? "—" : row.input.toLocaleString() + " (" + row.inputSamples + ")"}</td>
          <td>{row.output === null ? "—" : row.output.toLocaleString() + " (" + row.outputSamples + ")"}</td>
        </tr>)}</tbody></table>
    </>}
  </section>;
}
