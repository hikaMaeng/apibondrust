import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)(process.env.HEADLESS_BROWSER_PLAYWRIGHT_ROOT);
const output = dirname(fileURLToPath(import.meta.url));
const screens = join(output, "screenshots");
const host = process.argv[2] ?? "http://127.0.0.1:18182";
const url = `${host}/?lang=ko#backends`;
const browser = await chromium.launch({ headless: true, executablePath: process.env.HEADLESS_BROWSER_EXECUTABLE });
const report = { url, checks: [], errors: [] };
const models = { example: { backends: [{ backend: "linked", model: "example" }] } };
const linked = {
  base_url: "http://linked.invalid/v1",
  apis: ["responses", "openai"],
  auth: { scheme: "x-api-key", env: "FIXTURE_TOKEN" },
  queue_path: null,
  headers: { "X-Region": " fixture " },
};
let snapshot = {
  revision: "fixture-0", models, auto: null, decisions: null,
  backends: { linked, spare: { base_url: "http://spare.invalid/v1", apis: ["embeddings"] } },
};
const initial = structuredClone(snapshot.backends);
const payloads = [];
let job;
let failNext = false;

async function observe(options) {
  const page = await browser.newPage(options);
  page.setDefaultTimeout(6000);
  page.on("pageerror", error => report.errors.push(error.message));
  page.on("console", entry => { if (entry.type() === "error") report.errors.push(entry.text()); });
  return page;
}

try {
  await mkdir(screens, { recursive: true });
  const live = await observe({ viewport: { width: 1440, height: 980 } });
  await live.goto(url);
  const liveList = live.getByRole("list", { name: "백엔드 목록" });
  await liveList.waitFor();
  const real = await live.request.post(`${host}/api/native/settings-read`, { headers: { Origin: host }, data: {} });
  assert(real.ok());
  const configured = await real.json();
  const ids = Object.keys(configured.backends).sort();
  assert.equal(await liveList.getByRole("listitem").count(), ids.length);
  for (const id of ids) await liveList.getByRole("button", { name: id, exact: true }).waitFor();
  const selected = ids.find(id => id === "qwen-dell") ?? ids[0];
  await liveList.getByRole("button", { name: selected, exact: true }).click();
  const realForm = live.getByRole("form", { name: selected, exact: true });
  assert.equal(await realForm.getByLabel("기본 URL").inputValue(), configured.backends[selected].base_url);
  await live.screenshot({ path: join(screens, "desktop.png") });
  report.checks.push(`Live deployment listed ${ids.length} backends. The selected URL matched the read-only configuration response.`);
  await live.close();

  const page = await observe({ viewport: { width: 1250, height: 930 } });
  await page.route("**/api/native/**", async route => {
    const endpoint = new URL(route.request().url()).pathname.split("/").at(-1);
    if (endpoint === "settings-read") return route.fulfill({ json: snapshot });
    if (endpoint === "settings-job") return route.fulfill({ json: job });
    if (endpoint !== "settings-save") throw new Error(`Unexpected fixture request: ${endpoint}`);
    const payload = route.request().postDataJSON();
    payloads.push(payload);
    assert.equal(payload.revision, snapshot.revision);
    assert.deepEqual(payload.models, models);
    job = { id: `job-${payloads.length}`, state: "running" };
    await route.fulfill({ json: job });
    if (failNext) {
      failNext = false;
      job = { ...job, state: "failed", error: "native_validation_failed" };
    } else {
      snapshot = { ...snapshot, revision: `fixture-${payloads.length}`, backends: payload.backends };
      job = { ...job, state: "succeeded", mode: "reloaded" };
    }
  });
  await page.goto(url);
  const list = page.getByRole("list", { name: "백엔드 목록" });
  const add = page.getByRole("button", { name: "백엔드 추가" });
  const form = name => page.getByRole("form", { name, exact: true });
  const save = target => target.getByRole("button", { name: "저장하고 적용" });
  const remove = target => target.getByRole("button", { name: "백엔드 삭제" });
  const applied = page.getByRole("status").filter({ hasText: "설정을 적용했습니다." });

  await form("linked").getByRole("region", { name: "연결된 모델" }).getByText("example").waitFor();
  assert(await remove(form("linked")).isDisabled());
  assert(await save(form("linked")).isDisabled());
  await form("linked").getByLabel("동시 요청 수").fill("8");
  page.once("dialog", dialog => dialog.dismiss());
  await list.getByRole("button", { name: "spare" }).click();
  assert.equal(await form("linked").getByLabel("동시 요청 수").inputValue(), "8");
  await save(form("linked")).click();
  await applied.waitFor();
  assert.deepEqual(payloads[0].backends, { ...initial, linked: { ...linked, capacity: 8 } });
  report.checks.push("A linked backend cannot be deleted. Editing preserves siblings, API order, the existing auth alias, header value and optional fields.");

  await add.click();
  const draft = form("새 백엔드");
  await draft.getByLabel("백엔드 ID").fill("linked");
  await draft.getByLabel("기본 URL").fill("http://new.invalid/v1");
  await save(draft).click();
  await page.getByRole("alert").filter({ hasText: "이미 등록된 백엔드 ID입니다." }).waitFor();
  assert.equal(payloads.length, 1);
  await draft.getByLabel("백엔드 ID").fill("new-backend");
  await draft.getByRole("checkbox", { name: "openai", exact: true }).uncheck();
  await save(draft).click();
  await draft.getByRole("alert").filter({ hasText: "지원 API를 하나 이상 선택하세요." }).waitFor();
  assert.equal(payloads.length, 1);
  await draft.getByRole("checkbox", { name: "speech", exact: true }).check();
  await draft.getByLabel("인증 방식").selectOption("bearer");
  await draft.getByLabel("인증 환경 변수 이름").fill("NEW_BACKEND_TOKEN");
  await draft.getByText("상태 확인 경로와 헤더", { exact: true }).click();
  await draft.getByLabel("상태 확인 경로").fill("/ready");
  await draft.getByLabel("대기열 확인 경로").fill("/queue");
  await draft.getByRole("button", { name: "헤더 추가" }).click();
  await draft.getByLabel("헤더 이름").fill("X-Region");
  await draft.getByLabel("헤더 값").fill("test");
  failNext = true;
  await save(draft).click();
  await page.getByRole("alert").filter({ hasText: "현재 릴리스가 새 설정을 받아들이지 않았습니다." }).waitFor();
  assert.equal(await draft.getByLabel("대기열 확인 경로").inputValue(), "/queue");
  assert.equal(await list.getByRole("button", { name: "new-backend" }).count(), 0);
  await save(draft).click();
  await applied.waitFor();
  const expectedNew = {
    base_url: "http://new.invalid/v1", apis: ["speech"], capacity: 1,
    auth: { scheme: "bearer", env: "NEW_BACKEND_TOKEN" }, health_path: "/ready", queue_path: "/queue",
    headers: { "X-Region": "test" },
  };
  assert.deepEqual(payloads[2], payloads[1]);
  assert.deepEqual(snapshot.backends["new-backend"], expectedNew);
  assert.equal(await list.getByRole("button", { name: "new-backend" }).getAttribute("aria-current"), "true");
  report.checks.push("Create validates duplicates and API selection, keeps form input on apply failure, and saves auth, paths and headers on retry.");

  const created = form("new-backend");
  await created.getByRole("button", { name: "헤더 제거" }).click();
  await applied.waitFor({ state: "hidden" });
  await created.getByLabel("대기열 확인 경로").fill("");
  await created.getByLabel("인증 방식").selectOption("none");
  assert.equal(await created.getByLabel("인증 환경 변수 이름").isVisible(), false);
  await save(created).click();
  await applied.waitFor();
  assert.deepEqual(snapshot.backends["new-backend"], { ...expectedNew, auth: { scheme: "none" }, queue_path: null, headers: {} });
  page.once("dialog", dialog => dialog.dismiss());
  await remove(created).click();
  assert.equal(payloads.length, 4);
  page.once("dialog", async dialog => {
    assert.match(dialog.message(), /new-backend/);
    await dialog.accept();
  });
  await remove(created).click();
  await applied.waitFor();
  assert.equal(await list.getByRole("button", { name: "new-backend" }).count(), 0);
  assert.deepEqual(snapshot.backends, { ...initial, linked: { ...linked, capacity: 8 } });
  report.checks.push("Editing clears an optional path, custom headers and credentials. Confirmed deletion removes only the selected unused backend.");

  for (const locale of ["ko", "ar"]) {
    const mobile = await observe({ viewport: { width: 390, height: 844 } });
    await mobile.goto(`${host}/?lang=${locale}#backends`);
    await mobile.getByRole("form").waitFor();
    assert(await mobile.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    if (locale === "ko") await mobile.screenshot({ path: join(screens, "mobile.png"), fullPage: true });
    await mobile.close();
  }
  report.checks.push("Korean and Arabic layouts fit a 390 px viewport without horizontal scrolling.");
  assert.deepEqual(report.errors, []);
  report.status = "passed";
} catch (error) {
  report.status = "failed";
  report.failure = error.stack;
  throw error;
} finally {
  await writeFile(join(output, "report.json"), JSON.stringify(report, null, 2) + "\n", "utf8");
  console.log(JSON.stringify(report, null, 2));
  await browser.close();
}
