import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { join } from "node:path";

const { chromium } = createRequire(import.meta.url)(process.env.HEADLESS_BROWSER_PLAYWRIGHT_ROOT);
const host = "http://127.0.0.1:18182";
const korean = host + "/?lang=ko";
const output = process.argv[2];
const screens = join(output, "screenshots");
await mkdir(screens, { recursive: true });
const browser = await chromium.launch({ headless: true, executablePath: process.env.HEADLESS_BROWSER_EXECUTABLE });
const report = { url: korean, checks: [], errors: [] };

function observe(page) {
  page.on("pageerror", error => report.errors.push(error.message));
}

try {
  const desktop = await browser.newPage({ viewport: { width: 1280, height: 1000 } });
  observe(desktop);
  await desktop.goto(korean);
  await desktop.getByRole("status").filter({ hasText: "정상" }).waitFor();
  const runtime = desktop.getByRole("region", { name: "apibond 런타임" });
  const processes = desktop.getByRole("region", { name: "네이티브 프로세스" });
  const models = desktop.getByRole("region", { name: "서비스 중인 모델" });
  const boxes = await Promise.all([runtime.boundingBox(), processes.boundingBox(), models.boundingBox()]);
  assert(boxes[0].y + boxes[0].height < boxes[1].y && boxes[1].y + boxes[1].height < boxes[2].y);
  assert.equal(await processes.getByRole("rowheader").count(), 3);
  assert.deepEqual(await models.getByRole("tab").allTextContents(), ["LLM", "임베딩", "분류", "TTS", "ASR"]);
  report.checks.push("Runtime summary, native processes, and model tabs appear in order.");

  const status = await (await desktop.request.get(host + "/api/native/status")).json();
  assert.equal(status.modelRoutes.state, "verified");
  const expected = new Map([
    ["LLM", ["openai", "anthropic", "responses"]],
    ["임베딩", ["embeddings"]],
    ["분류", ["systemone", "decisions"]],
    ["TTS", ["speech"]],
    ["ASR", ["transcriptions"]],
  ]);
  const counts = {};
  for (const [name, apis] of expected) {
    const tab = models.getByRole("tab", { name, exact: true });
    if (name === "LLM") assert.equal(await tab.getAttribute("aria-selected"), "true");
    else await tab.click();
    const panel = models.getByRole("tabpanel", { name, exact: true });
    await panel.waitFor();
    assert.equal(await tab.getAttribute("aria-selected"), "true");
    assert.equal(await models.getByRole("tabpanel").count(), 1);
    const ids = status.modelRoutes.models.filter(model => apis.some(api => model.apis.includes(api))).map(model => model.id);
    const actual = await panel.getByRole("article").all();
    assert.equal(actual.length, ids.length);
    for (const id of ids) await panel.getByRole("article", { name: id, exact: true }).waitFor();
    counts[name] = ids.length;
    if (name === "LLM") {
      await panel.getByRole("heading", { name: "자동 모델 (auto)" }).waitFor();
      await desktop.screenshot({ path: join(screens, "overview-llm.png") });
    } else if (name === "분류") {
      await panel.getByRole("heading", { name: "로드된 분류 모델" }).waitFor();
      const classifier = await (await desktop.request.get(host + "/api/native/classifiers")).json();
      for (const row of classifier.models.filter(row => row.load === "loaded")) {
        await panel.getByRole("rowheader", { name: row.model, exact: true }).waitFor();
      }
      counts[name] += classifier.models.filter(row => row.load === "loaded").length;
    }
  }
  report.checks.push({ "visible model cards and classifier rows by tab": counts });

  const asr = models.getByRole("tab", { name: "ASR", exact: true });
  await asr.press("ArrowRight");
  assert.equal(await models.getByRole("tab", { name: "LLM" }).getAttribute("aria-selected"), "true");
  await models.getByRole("tab", { name: "LLM" }).press("End");
  assert.equal(await asr.getAttribute("aria-selected"), "true");
  await asr.press("ArrowLeft");
  assert.equal(await models.getByRole("tab", { name: "TTS" }).getAttribute("aria-selected"), "true");
  await models.getByRole("tab", { name: "TTS" }).press("Home");
  assert.equal(await models.getByRole("tab", { name: "LLM" }).getAttribute("aria-selected"), "true");
  await models.getByRole("tab", { name: "TTS" }).click();
  await desktop.getByRole("button", { name: "새로고침", exact: true }).click();
  assert.equal(await models.getByRole("tab", { name: "TTS" }).getAttribute("aria-selected"), "true");
  report.checks.push("Arrow keys wrap. Home and End select the first and last tabs. Refresh keeps the selected category.");

  const mobile = await browser.newPage({ viewport: { width: 390, height: 844 } });
  observe(mobile);
  await mobile.goto(korean);
  await mobile.getByRole("tab", { name: "TTS" }).click();
  await mobile.getByRole("article", { name: "omnivoice", exact: true }).waitFor();
  assert(await mobile.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await mobile.getByRole("tablist").evaluate(node => node.scrollIntoView({ block: "start" }));
  await mobile.screenshot({ path: join(screens, "mobile-tts.png") });
  report.checks.push("At 390 pixels wide, TTS is usable without horizontal page scrolling.");

  const rtl = await browser.newPage();
  observe(rtl);
  await rtl.goto(host + "/?lang=ar");
  await rtl.getByRole("tab", { name: "LLM" }).press("ArrowLeft");
  assert.equal(await rtl.getByRole("tab", { name: "التضمين" }).getAttribute("aria-selected"), "true");
  report.checks.push("Horizontal arrow navigation follows the Arabic reading direction.");

  assert.deepEqual(report.errors, []);
  report.status = "passed";
} catch (error) {
  report.status = "failed";
  report.failure = error.message;
  throw error;
} finally {
  await writeFile(join(output, "report.json"), JSON.stringify(report, null, 2) + "\n", "utf8");
  console.log(JSON.stringify(report, null, 2));
  await browser.close();
}
