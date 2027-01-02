import { useEffect, useState, useSyncExternalStore } from "react";
import { FlaskConical, Play } from "lucide-react";
import { ApiError, nativeApi, meshModel, parseImageOptions } from "dashboard_domain/front";
import { maxTestAudioBytes } from "dashboard_domain/common";
import type { Models, Probe, TestKind, TestRequest, TestResult } from "dashboard_domain/common";
import { Button } from "../components/ui/button";
import { t } from "../i18n";
import { endpointIds, endpoints } from "./endpoints";
import type { Endpoint } from "./endpoints";
import { ImageResult, VideoResult } from "./media";
import { MeshFields, MeshResult } from "./mesh";
import { ImageFields, imageErrors } from "./images";
import { RSC } from "./resource";

const healthEndpoint = "/healthz";
const modelsEndpoint = "/v1/models";

function ProbeLine({ label, probe }: { label: string; probe: Probe }) {
  return <div className="probe-line"><span>{label}</span><code>{probe.http ?? "—"}</code><code>{probe.ms} ms</code></div>;
}

function readAudio(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const data = String(reader.result);
      resolve(data.slice(data.indexOf(",") + 1));
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

export function Checks() {
  const [models, setModels] = useState<Models>();
  const [endpoint, setEndpoint] = useState<Endpoint>(() => location.hash === "#checks/mesh" ? "mesh" : "chat");
  const [selected, setSelected] = useState("");
  const [prompt, setPrompt] = useState("");
  const [stream, setStream] = useState(true);
  const [question, setQuestion] = useState("");
  const [voice, setVoice] = useState("");
  const [voices, setVoices] = useState<Awaited<ReturnType<typeof nativeApi.voices>>>();
  const [file, setFile] = useState<File>();
  const [pending, setPending] = useState<TestKind>();
  const [result, setResult] = useState<TestResult>();
  const [fault, setFault] = useState<string>();
  useSyncExternalStore(meshModel.subscribe, meshModel.version);
  const mesh = meshModel.read();
  const locked = Boolean(pending) || mesh.pending;
  const modelIds = endpoint === "voices" ? [] : endpoint === "chat"
    ? models?.chatIds ?? [] : models?.apiIds?.[endpoint] ?? [];
  const preferred = selected || (endpoint === "mesh" ? mesh.active : "");
  const model = modelIds.includes(preferred) ? preferred : modelIds[0] ?? "";
  const options = endpoint === "mesh" ? models?.meshOptions?.[model] : undefined;
  const imageProfile = endpoint === "images" ? models?.imageOptions?.[model] : undefined;
  const [imageError, setImageError] = useState<string>();
  useEffect(() => {
    if (options && !mesh.pending) meshModel.activate(model, options);
  }, [model, options, mesh.pending]);
  const isDecision = endpoint === "systemone" || endpoint === "decisions";
  const isMedia = endpoint === "mesh" || endpoint === "images" || endpoint === "videos";
  const hasText = endpoint !== "mesh" && endpoint !== "voices" && endpoint !== "transcriptions";
  const fileValid = Boolean(file && file.size > 0 && file.size <= maxTestAudioBytes);
  const canRun = !locked && (endpoint === "voices" || model && (
    endpoint === "mesh" ? Boolean(mesh.file && options && mesh.active === model) : endpoint === "transcriptions" ? fileValid : prompt.trim() &&
      (!isDecision || question.trim()) && (endpoint !== "speech" || voice.trim())
  ));

  useEffect(() => {
    let alive = true;
    nativeApi.models().then(data => { if (alive) setModels(data); })
      .catch(() => { if (alive) setModels({ ids: [], chatIds: [], http: null, ms: 0 }); });
    return () => { alive = false; };
  }, []);

  useEffect(() => {
    if (endpoint !== "speech") return;
    let alive = true;
    nativeApi.voices()
      .then(data => { if (alive) setVoices(data); })
      .catch(() => { if (alive) setVoices({ http: null, ms: 0, voices: [] }); });
    return () => { alive = false; };
  }, [endpoint]);

  async function run(kind: TestKind, input: () => TestRequest | Promise<TestRequest>) {
    setPending(kind);
    setResult(undefined);
    setFault(undefined);
    try {
      const response = await nativeApi.test(await input());
      if (response.kind === "connectivity") setModels(response.models);
      setResult(response);
    } catch (error) {
      setFault(error instanceof ApiError ? error.message : "unavailable");
    } finally {
      setPending(undefined);
    }
  }

  function request(): TestRequest | Promise<TestRequest> {
    const input = prompt.trim();
    switch (endpoint) {
      case "mesh": throw new Error("Mesh tests use a binary response");
      case "voices": return { kind: endpoint };
      case "chat": return { kind: endpoint, model, prompt: input, stream };
      case "systemone":
      case "decisions": return { kind: endpoint, model, input, question: question.trim() };
      case "speech": return { kind: endpoint, model, input, voice: voice.trim() };
      case "transcriptions": {
        if (!file) throw new Error("missing audio file");
        return readAudio(file).then(audio => ({ kind: endpoint, model, audio, fileName: file.name }));
      }
      default: return { kind: endpoint, model, input };
    }
  }

  const passed = result?.kind === "connectivity"
    ? result.health.http === 200 && result.models.http === 200
    : result?.kind === "chat" ? result.http === 200 && result.done : result?.ok;

  return (
    <div className="surface">
      <div className="page-heading">
        <div><h1>{t[RSC.CHECKS_PAGE_TITLE_TEXT]}</h1><p>{t[RSC.CHECKS_PAGE_SUBTITLE_TEXT]}</p></div>
      </div>

      <section className="connectivity" aria-labelledby="connectivity-title">
        <div><h2 id="connectivity-title">{t[RSC.CHECKS_LINK_TITLE_TEXT]}</h2>
          <p><code>{healthEndpoint}</code> <code>{modelsEndpoint}</code></p></div>
        <Button variant="outline" disabled={locked} onClick={() => void run("connectivity", () => ({ kind: "connectivity" }))}>
          <FlaskConical size={15} aria-hidden="true" />{t[RSC.CHECKS_LINK_RUN_BUTTON]}
        </Button>
      </section>

      <div className="test-grid">
        <form className="test-form" aria-labelledby="inference-title" onSubmit={event => {
          event.preventDefault();
          if (!canRun) return;
          if (endpoint === "mesh") {
            setResult(undefined);
            setFault(undefined);
            void meshModel.run(model);
          } else if (endpoint === "images" && imageProfile) {
            const options = parseImageOptions(imageProfile, new FormData(event.currentTarget));
            if (typeof options === "string") {
              setImageError(imageErrors[options]);
              return;
            }
            void run(endpoint, () => ({ kind: "images", model, input: prompt.trim(), options }));
          } else void run(endpoint, request);
        }}>
          <h2 id="inference-title">{t[RSC.CHECKS_API_TITLE_TEXT]}</h2>
          <label htmlFor="test-api">{t[RSC.CHECKS_API_ENDPOINT_LABEL]}</label>
          <select id="test-api" value={endpoint} aria-describedby="test-path" disabled={locked} onChange={event => {
            setEndpoint(event.target.value as Endpoint);
            history.replaceState(null, "", event.target.value === "mesh" ? "#checks/mesh" : "#checks");
            setSelected("");
            setImageError(undefined);
            setPrompt("");
            setQuestion("");
            setFile(undefined);
            setResult(undefined);
            setFault(undefined);
          }}>
            {endpointIds.map(id => <option value={id} key={id}>{t[endpoints[id][1]]}</option>)}
          </select>
          <code id="test-path" className="test-path">{endpoints[endpoint][0]}</code>
          {endpoint !== "voices" && <>
            <label htmlFor="model">{t[RSC.CHECKS_CHAT_MODEL_LABEL]}</label>
            <select id="model" value={model} onChange={event => {
              setSelected(event.target.value);
              setImageError(undefined);
              if (endpoint === "images") { setResult(undefined); setFault(undefined); }
            }} disabled={!model || locked}>
              {!model && <option value="">{t[!models ? RSC.CHECKS_CHAT_LOADING_STATUS : endpoint === "mesh" ? RSC.CHECKS_MESH_MISSING_MESSAGE : RSC.CHECKS_CHAT_NO_MODELS_MESSAGE]}</option>}
              {modelIds.map(id => <option value={id} key={id}>{id}</option>)}
            </select>
          </>}
          {endpoint === "mesh" && <MeshFields disabled={locked} />}
          {hasText && <>
            <label htmlFor="prompt">{t[endpoint === "chat" || isMedia
              ? RSC.CHECKS_CHAT_PROMPT_LABEL : RSC.CHECKS_API_INPUT_LABEL]}</label>
            <textarea id="prompt" value={prompt} onChange={event => setPrompt(event.target.value)}
              maxLength={1200} rows={4} disabled={locked} required />
          </>}
          {imageProfile && <ImageFields key={model} profile={imageProfile} disabled={locked}
            error={imageError} clearError={() => setImageError(undefined)} />}
          {isDecision && <>
            <label htmlFor="test-question">{t[RSC.CHECKS_API_QUESTION_LABEL]}</label>
            <input id="test-question" value={question} onChange={event => setQuestion(event.target.value)}
              maxLength={500} disabled={locked} required />
          </>}
          {endpoint === "speech" && <>
            <label htmlFor="test-voice">{t[RSC.CHECKS_API_VOICE_LABEL]}</label>
            <input id="test-voice" value={voice} list="test-voices" aria-describedby="test-voice-hint"
              onChange={event => setVoice(event.target.value)}
              maxLength={200} disabled={locked} required />
            <datalist id="test-voices">
              {voices?.voices.map(item => <option value={item.id} label={item.name ?? item.id} key={item.id} />)}
            </datalist>
            <p id="test-voice-hint" className="test-path">{t[RSC.CHECKS_API_VOICE_MESSAGE]}</p>
          </>}
          {endpoint === "transcriptions" && <>
            <label htmlFor="test-file">{t[RSC.CHECKS_API_FILE_LABEL]}</label>
            <input id="test-file" type="file" accept="audio/*,video/mp4,video/webm,.m4a,.opus,.ogg,.webm"
              aria-describedby="test-file-limit" aria-invalid={Boolean(file && !fileValid)}
              disabled={locked} required onChange={event => setFile(event.target.files?.[0])} />
            <p id="test-file-limit" role={file && !fileValid ? "alert" : undefined} className="test-path">
              {t[RSC.CHECKS_API_FILE_MESSAGE]}
            </p>
          </>}
          {endpoint === "chat" && <label className="checkbox">
            <input type="checkbox" checked={stream} disabled={locked} onChange={event => setStream(event.target.checked)} />
            {t[RSC.CHECKS_CHAT_STREAM_LABEL]}
          </label>}
          <div className="actions"><Button disabled={!canRun}>
            <Play size={15} aria-hidden="true" />{t[isMedia ? RSC.CHECKS_API_GENERATE_BUTTON : RSC.CHECKS_API_RUN_BUTTON]}</Button></div>
        </form>

        <section className="test-response" aria-labelledby="result-title">
          <div className="section-heading"><h2 id="result-title">{t[RSC.CHECKS_RESULT_TITLE_TEXT]}</h2>
            {result && !(result.kind === "videos" && result.video) && <span className={`pill ${passed ? "good" : "bad"}`}><i aria-hidden="true" />
              {t[passed ? RSC.CHECKS_RESULT_PASSED_STATUS : RSC.CHECKS_RESULT_FAILED_STATUS]}</span>}
          </div>
          <div role="status" className="test-output">
            {pending && <p>{t[RSC.CHECKS_RESULT_RUNNING_STATUS]}</p>}
            {fault && <p className="notice-error">
              {t[fault === "busy" ? RSC.CHECKS_RESULT_BUSY_ALERT : fault === "unknown_model"
                ? RSC.CHECKS_CHAT_NO_MODELS_MESSAGE : RSC.CHECKS_RESULT_ERROR_ALERT]}</p>}
            {endpoint === "mesh" && !pending && !fault && !result && <MeshResult />}
            {endpoint !== "mesh" && !pending && !fault && !result && <p>{t[RSC.CHECKS_RESULT_EMPTY_MESSAGE]}</p>}
            {result?.kind === "connectivity" && <>
              <ProbeLine label={healthEndpoint} probe={result.health} />
              <ProbeLine label={modelsEndpoint} probe={result.models} />
              <ul className="model-list">{result.models.ids.map(id => <li key={id}><code>{id}</code></li>)}</ul>
            </>}
            {result?.kind === "chat" && <>
              <ProbeLine label={endpoints.chat[0]} probe={result} />
              <code>{result.model}</code>
              {result.stream && <p className="stream-summary">{t[RSC.CHECKS_RESULT_FRAMES_TEXT]} <code>{result.frames}</code> <code>{result.done ? "[DONE]" : "—"}</code></p>}
              {result.output && <pre>{result.output}</pre>}
              {!result.done && <p>{t[RSC.CHECKS_RESULT_INCOMPLETE_ALERT]}</p>}
            </>}
            {result && result.kind !== "connectivity" && result.kind !== "chat" && <>
              <ProbeLine label={endpoints[result.kind][0]} probe={result} />
              {result.model && <code>{result.model}</code>}
              {result.audio && <audio controls aria-label={t[RSC.CHECKS_RESULT_AUDIO_LABEL]}
                src={`data:audio/wav;base64,${result.audio}`} />}
              {result.image && <ImageResult image={result.image} />}
              {result.images?.map((image, index) => <ImageResult key={index} image={image} number={index + 1} />)}
              {result.video && <VideoResult key={result.video.id} initial={result.video} />}
              {result.output && <pre>{result.output}</pre>}
              {result.truncated && <p>{t[RSC.CHECKS_RESULT_TRUNCATED_MESSAGE]}</p>}
              {!result.ok && !result.output && !result.truncated && <p>{t[result.timedOut
                ? RSC.CHECKS_RESULT_TIMEOUT_ALERT : RSC.CHECKS_RESULT_RESPONSE_ALERT]}</p>}
            </>}
          </div>
        </section>
      </div>
    </div>
  );
}
