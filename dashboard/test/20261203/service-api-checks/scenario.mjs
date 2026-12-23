import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)(process.env.HEADLESS_BROWSER_PLAYWRIGHT_ROOT);
const origin = "http://127.0.0.1:18182";
const url = origin + "/?lang=ko#checks";
const out = new URL("./", import.meta.url);
await mkdir(new URL("screenshots/", out), { recursive: true });
const browser = await chromium.launch({ executablePath: process.env.HEADLESS_BROWSER_EXECUTABLE });
const report = { url, results: {}, errors: [] };
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
page.on("pageerror", error => report.errors.push(error.message));
page.on("console", message => { if (message.type() === "error") report.errors.push(message.text()); });
const pick = page.getByLabel("API", { exact: true });
const model = page.getByLabel("모델", { exact: true });
const result = page.getByRole("region", { name: "결과" });
const go = page.getByRole("button", { name: "API 실행" });
async function clickAndRead(button, kind) {
  const response = page.waitForResponse(r => r.url() === origin + "/api/native/test" && r.request().method() === "POST", { timeout: 140000 });
  await button.click();
  const bridge = await response;
  const data = await bridge.json();
  const passed = kind === "connectivity" ? data.health?.http === 200 && data.models?.http === 200 :
    kind === "chat" ? data.http === 200 && data.done : data.ok;
  report.results[kind] = { bridge: bridge.status(), http: data.http, ms: data.ms, passed: Boolean(passed), model: data.model, frames: data.frames,
    ...(passed ? {} : { error: data.timedOut ? "Gateway response timed out" : data.error ?? data.output?.slice(0, 800) }) };
  console.log(kind, JSON.stringify(report.results[kind]));
  if (data.kind) await result.getByText(passed ? "통과" : "실패", { exact: true }).waitFor();
  return data;
}

try {
  const modelsResponse = page.waitForResponse(r => r.url() === origin + "/api/native/models");
  await page.goto(url);
  await page.getByRole("main").getByRole("heading", { name: "서비스 테스트" }).waitFor();
  const models = await (await modelsResponse).json();
  const choices = { chat: models.chatIds, ...models.apiIds };
  assert.equal(await pick.getByRole("option").count(), 9);
  await clickAndRead(page.getByRole("button", { name: "연결 테스트" }), "connectivity");

  let wav;
  for (const [kind, path] of Object.entries({
    transcriptions: "/v1/audio/transcriptions", voices: "/v1/audio/voices",
    embeddings: "/v1/embeddings", systemone: "/v1/systemone", decisions: "/v1/decisions",
    chat: "/v1/chat/completions", responses: "/v1/responses", messages: "/v1/messages", speech: "/v1/audio/speech"
  })) {
    await pick.selectOption(kind);
    await page.getByRole("form", { name: "API 테스트" }).getByText(new RegExp(path + "$")).waitFor();
    if (kind === "voices") {
      assert.equal(await model.count(), 0);
    } else {
      assert.deepEqual(await model.getByRole("option").allTextContents(), choices[kind]);
      await model.selectOption(({speech: process.env.APIBOND_TEST_TTS_MODEL ?? "tts-1", transcriptions: "whisper-1"})[kind] ?? choices[kind][0]);
    }
    if (kind === "transcriptions") {
      wav = await readFile(process.env.APIBOND_TEST_WAV);
      assert(wav.length > 8192);
      await page.getByLabel("오디오 파일").setInputFiles({ name: "test-audio.wav", mimeType: "audio/wav", buffer: wav });
    } else if (kind !== "voices") {
      await page.getByLabel(kind === "chat" ? "프롬프트" : "입력 문장", { exact: true }).fill(
        kind === "speech" ? "The apple is on the table." : "I would like to track my parcel."
      );
    }
    if (kind === "systemone" || kind === "decisions") await page.getByLabel("분류 질문").fill("Is this about a shipment?");
    if (kind === "speech") {
      const voiceOptions = await (await page.request.get(origin + "/api/native/voices")).json();
      const sample = voiceOptions.voices.find(item => item.name?.startsWith("Windows Heami"));
      assert(sample, "A registered synthetic test voice is required");
      await page.getByLabel("목소리 ID").fill(sample.id);
    }
    const data = await clickAndRead(go, kind);
    if (kind === "speech" && data.audio) {
      const player = page.getByLabel("합성 음성");
      await player.waitFor({ state: "attached" });
      report.results[kind].duration = await player.evaluate(audio => audio.readyState >= 1 ? audio.duration :
        new Promise((resolve, reject) => {
          audio.addEventListener("loadedmetadata", () => resolve(audio.duration), { once: true });
          audio.addEventListener("error", reject, { once: true });
          setTimeout(() => reject(new Error("Audio did not load")), 5000);
        }));
      assert(report.results[kind].duration > 0);
      wav = Buffer.from(data.audio, "base64");
      report.results[kind].bytes = wav.length;
      await page.screenshot({ path: new URL("screenshots/tts.png", out).pathname.slice(1), fullPage: true });
      await pick.selectOption("transcriptions");
      await model.selectOption("whisper-1");
      await page.getByLabel("오디오 파일").setInputFiles({ name: "synthesized.wav", mimeType: "audio/wav", buffer: wav });
      const roundTrip = await clickAndRead(go, "synthesized-asr");
      if (roundTrip.ok) {
        const transcript = JSON.parse(roundTrip.output).text;
        assert.match(transcript, /apple/i);
        report.results["synthesized-asr"].transcript = transcript;
      }
    }
    if (kind === "transcriptions" && data.ok) {
      const transcript = JSON.parse(data.output).text;
      assert.match(transcript, /apple/i);
      report.results[kind].transcript = transcript;
      await page.screenshot({ path: new URL("screenshots/asr.png", out).pathname.slice(1), fullPage: true });
    }
  }
  const mobile = await browser.newPage({ viewport: { width: 390, height: 844 } });
  await mobile.goto(url);
  await mobile.getByLabel("API", { exact: true }).selectOption("transcriptions");
  await mobile.getByRole("option", { name: "whisper-1", exact: true }).waitFor({ state: "attached" });
  assert(await mobile.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  await mobile.screenshot({ path: new URL("screenshots/mobile.png", out).pathname.slice(1), fullPage: true });
  report.mobile = "no horizontal overflow";
  assert(report.errors.length === 0);
  if (Object.values(report.results).some(item => !item.passed)) process.exitCode = 1;
} catch (error) {
  report.failure = error.message;
  console.error(error);
  process.exitCode = 1;
} finally {
  await writeFile(new URL("report.json", out), JSON.stringify(report, null, 2));
  await browser.close();
}
