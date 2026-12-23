import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)(process.env.HEADLESS_BROWSER_PLAYWRIGHT_ROOT);
const origin = "http://127.0.0.1:18182";
const url = `${origin}/?lang=ko`;
const videoOnly = process.argv.includes("--video-only");
const resumeVideo = process.argv.find(argument => argument.startsWith("--resume-video="))?.slice("--resume-video=".length);
const out = new URL("./", import.meta.url);
const initial = videoOnly ? JSON.parse(await readFile(new URL("report-initial.json", out), "utf8")) : undefined;
const results = initial ? { image: initial.results.image } : {};
const errors = [];
const screenshots = initial ? { image: initial.screenshots.image } : {};
await mkdir(new URL("screenshots/", out), { recursive: true });
const browser = await chromium.launch({ executablePath: process.env.HEADLESS_BROWSER_EXECUTABLE });
const page = await browser.newPage({ viewport: { width: 1440, height: 920 } });
page.setDefaultTimeout(20_000);
page.on("pageerror", error => errors.push(error.message));
page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
const imageModel = "unsloth-noobai-xl";
const videoModel = "unsloth-ltx-2.5";
const resultRegion = page.getByRole("region", { name: "결과" });

async function screenshot(name) {
  screenshots[name] = `screenshots/${name}.png`;
  await page.screenshot({ path: fileURLToPath(new URL(screenshots[name], out)) });
}

async function verify(name, run) {
  try {
    results[name] = { status: "passed", ...await run() };
    await screenshot(name);
    console.log(name, JSON.stringify(results[name]));
  } catch (error) {
    results[name] = { status: "failed", error: error.message };
    await screenshot(`${name}-failed`);
    console.log(name, JSON.stringify(results[name]));
  }
}

async function submit(kind, model, prompt) {
  const form = page.getByRole("form", { name: "API 테스트" });
  await form.getByLabel("API", { exact: true }).selectOption(kind);
  await form.getByLabel("모델", { exact: true }).selectOption(model);
  await form.getByLabel("프롬프트", { exact: true }).fill(prompt);
  const response = page.waitForResponse(r => r.url() === `${origin}/api/native/test`
    && r.request().method() === "POST", { timeout: 325_000 });
  await form.getByRole("button", { name: "생성", exact: true }).click();
  const bridge = await response;
  assert.equal(bridge.request().postDataJSON().model, model);
  const data = await bridge.json();
  assert.equal(bridge.status(), 200, JSON.stringify(data).slice(0, 2000));
  assert.equal(data.ok, true, JSON.stringify(data).slice(0, 2000));
  return data;
}

try {
  await page.goto(`${url}#overview`);
  await verify("routing", async () => {
    for (const [label, model] of [["영상", videoModel], ["이미지", imageModel]]) {
      await page.getByRole("tab", { name: label, exact: true }).click();
      await page.getByRole("tabpanel", { name: label }).getByRole("heading", { name: model }).waitFor({ timeout: 20_000 });
    }
    const notice = page.getByText("유형을 확인하지 못한 모델", { exact: false });
    if (await notice.count()) {
      assert.doesNotMatch(await notice.textContent(), /unsloth-(?:noobai-xl|ltx-2\.5)/);
    }
    return { models: [imageModel, videoModel] };
  });
  await page.getByRole("link", { name: "테스트", exact: true }).click();
  if (!videoOnly) await verify("image", async () => {
    const data = await submit("images", imageModel, "A small red sailboat on a quiet blue lake, still water, watercolor.");
    const preview = resultRegion.getByRole("img", { name: "생성된 이미지" });
    await preview.waitFor();
    await page.waitForFunction(() => [...document.images].some(img => img.alt === "생성된 이미지" && img.naturalWidth > 0));
    const downloadReady = page.waitForEvent("download");
    await resultRegion.getByRole("link", { name: "다운로드", exact: true }).click();
    const download = await downloadReady;
    assert.equal(await download.failure(), null);
    return { http: data.http, mime: data.image.mime, ms: data.ms, file: download.suggestedFilename(),
      pixels: await preview.evaluate(img => [img.naturalWidth, img.naturalHeight]) };
  });
  await verify("video", async () => {
    if (resumeVideo) {
      // Repeat the UI checks for a job that the live submission already accepted.
      await page.route(`${origin}/api/native/test`, route => route.fulfill({ json: {
        kind: "videos", model: videoModel, http: 200, ms: 0, ok: true,
        video: { id: resumeVideo, status: "queued", progress: 0 }
      } }), { times: 1 });
    }
    const data = await submit("videos", videoModel, "A small red sailboat drifts slowly across a still blue lake. Fixed camera.");
    console.log("video accepted", data.http, data.video.id, data.video.status);
    const terminal = resultRegion.getByText(/^(영상 생성 완료|영상 생성 실패|영상 생성 취소됨)$/);
    await terminal.waitFor({ timeout: 540_000 });
    assert.equal((await terminal.textContent()).trim(), "영상 생성 완료", await resultRegion.innerText());
    const preview = resultRegion.getByLabel("생성된 영상", { exact: true });
    await preview.waitFor({ state: "attached" });
    await preview.evaluate(video => {
      video.muted = true;
      void video.play();
    });
    await page.waitForFunction(() => [...document.querySelectorAll("video")].some(video => video.currentTime > 0),
      undefined, { timeout: 15_000 });
    const dimensions = await preview.evaluate(video => {
      video.pause();
      return { width: video.videoWidth, height: video.videoHeight, duration: video.duration, played: video.currentTime };
    });
    assert.ok(dimensions.played > 0);
    const href = await resultRegion.getByRole("link", { name: "다운로드", exact: true }).getAttribute("href");
    const partial = await page.request.get(new URL(href, origin).href, { headers: { Range: "bytes=0-31" } });
    assert.equal(partial.status(), 206);
    assert.match(partial.headers()["content-range"], /^bytes 0-31\/\d+$/);
    assert.equal((await partial.body()).length, 32);
    const ready = page.waitForEvent("download");
    await resultRegion.getByRole("link", { name: "다운로드", exact: true }).click();
    const download = await ready;
    assert.equal(await download.failure(), null);
    return { http: data.http, id: data.video.id, range: partial.status(), file: download.suggestedFilename(), ...dimensions };
  });
} finally {
  await writeFile(new URL("report.json", out), JSON.stringify({
    url, results, errors, screenshots, resumedVideo: resumeVideo, initialReport: initial ? "report-initial.json" : undefined
  }, null, 2) + "\n");
  await browser.close();
}
if (Object.values(results).some(item => item.status === "failed") || errors.length) process.exitCode = 1;
