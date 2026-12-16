import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

assert.ok(process.argv[2], "Pass the path to the Rust pilsner executable");
const binary = resolve(process.argv[2]);
const web = resolve(
  process.env.PILSNER_WEB_DIST ??
    fileURLToPath(new URL("../packages/app/dist", import.meta.url))
);
assert.ok(
  existsSync(join(web, "index.html")),
  "Build the production workspace web app first"
);
const require = createRequire(
  process.env.PILSNER_WORKSPACE_DEPS
    ? resolve(process.env.PILSNER_WORKSPACE_DEPS, "package.json")
    : import.meta.url
);
const { chromium, expect } = require("@playwright/test");
const root = mkdtempSync(join(tmpdir(), "pilsner-chromium-project-icons-"));
const home = join(root, "home");
const project = join(root, "orchard-project");
const endpoint = join(home, "runtime/endpoint.json");
const password = randomUUID();
mkdirSync(home, { mode: 0o700 });
mkdirSync(project, { mode: 0o700 });
writeFileSync(join(home, "password"), password, { mode: 0o600 });
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile: join(home, "password"),
    providers: Object.fromEntries(
      ["claude", "codex", "copilot", "omp", "opencode", "pi"].map((id) => [
        id,
        { disabled: true },
      ])
    ),
  }),
  { mode: 0o600 }
);

const cli = (...args) =>
  JSON.parse(
    execFileSync(binary, ["--home", home, "--json", ...args], {
      env: { PATH: "/usr/bin:/bin", HOME: home, TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 20_000,
    })
  );
const sent = [];
const replies = [];
const errors = [];
let started = false,
  browser;

function start() {
  const server = cli("daemon", "start", "--web", web);
  started = true;
  const { listen } = JSON.parse(readFileSync(endpoint, "utf8"));
  assert.match(listen, /^127\.0\.0\.1:\d+$/);
  return { ...server, listen };
}

async function stop() {
  if (!started) return;
  cli("daemon", "stop");
  await expect.poll(() => existsSync(endpoint)).toBe(false);
  started = false;
}

async function connect(server, workspace) {
  const context = await browser.newContext({
    viewport: { width: 1680, height: 1000 },
    locale: "en-US",
    serviceWorkers: "block",
  });
  const page = await context.newPage();
  page.setDefaultTimeout(12_000);
  const base = "http://" + server.listen;
  await page.route("**/*", (route) =>
    route
      .request()
      .url()
      .startsWith(base + "/")
      ? route.continue()
      : route.abort()
  );
  await page.routeWebSocket("**", (route) =>
    route.url() === "ws://" + server.listen + "/ws"
      ? route.connectToServer()
      : route.close()
  );
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    for (const [event, bucket] of [
      ["framesent", sent],
      ["framereceived", replies],
    ]) {
      ws.on(event, ({ payload }) => {
        if (typeof payload === "string" && payload.startsWith("{")) {
          const { message } = JSON.parse(payload);
          if (message) bucket.push({ page, message });
        }
      });
    }
  });
  await page.goto(base);
  await page.getByText("Direct connection", { exact: true }).first().click();
  await page.locator('input[type="url"]').fill("127.0.0.1");
  await page.getByPlaceholder("7878").fill(server.listen.split(":").at(-1));
  await page.locator('input[type="password"]').first().fill(password);
  await page.getByText("Connect", { exact: true }).last().click();
  await expect(
    page
      .getByTestId("sidebar-workspace-row-" + server.serverId + ":" + workspace)
      .filter({ visible: true })
  ).toBeVisible();
  return { context, page };
}


const AUTOMATIC = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
const CUSTOM = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC";
const uri = (bytes) => "data:image/png;base64," + bytes;
const projectRow = (page) => page.locator('[data-testid^="sidebar-project-row-"]:visible')
  .filter({ hasText: "orchard-project" });

async function openSheet(page) {
  const row = projectRow(page);
  await expect(row).toHaveCount(1);
  const id = (await row.getAttribute("data-testid")).slice("sidebar-project-row-".length);
  await row.click({ button: "right" });
  await page.getByTestId("sidebar-project-menu-open-settings-" + id).click();
  await page.getByTestId("project-edit-button").click();
  const sheet = page.getByTestId("project-edit-sheet");
  await expect(sheet.getByTestId("project-edit-choose-image")).toBeVisible();
  return sheet;
}

async function expectImage(scope, bytes) {
  await expect(scope.locator('img[src="' + uri(bytes) + '"]').first()).toHaveCount(1);
}

async function save(page, sheet, projectId, source) {
  const previous = sent.length;
  await sheet.getByTestId("project-edit-save").click();
  const request = () => sent.slice(previous).find(({ message }) => message.type === "project.icon.set.request")?.message;
  await expect.poll(request).toMatchObject({ projectId, source });
  await expect.poll(() => replies.find(({ message }) =>
    message.type === "project.icon.set.response" && message.payload.requestId === request()?.requestId
  )?.message.payload).toMatchObject({ projectId, accepted: true, error: null });
  await expect(sheet).not.toBeVisible();
  await expect(page.getByText("Project updated", { exact: true })).toBeVisible();
}

try {
  const publicDir = join(project, "public");
  mkdirSync(publicDir);
  const favicon = join(publicDir, "favicon.png");
  writeFileSync(favicon, Buffer.from(AUTOMATIC, "base64"));
  const server = start();
  const workspace = cli("workspace", "create", project);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const { page } = await connect(server, workspace.id);
  await expectImage(projectRow(page), AUTOMATIC);
  let sheet = await openSheet(page);
  const chooser = page.waitForEvent("filechooser");
  await sheet.getByTestId("project-edit-choose-image").click();
  await (await chooser).setFiles({
    name: "project-icon.png",
    mimeType: "image/png",
    buffer: Buffer.from(CUSTOM, "base64"),
  });
  await expect(sheet.getByText("project-icon.png", { exact: true })).toBeVisible();
  await expectImage(sheet, CUSTOM);
  await save(page, sheet, workspace.projectId, { type: "upload", data: CUSTOM });
  await page.goBack();
  await expectImage(projectRow(page), CUSTOM);

  sheet = await openSheet(page);
  await expectImage(sheet, CUSTOM);
  await sheet.getByTestId("project-edit-use-automatic").click();
  await save(page, sheet, workspace.projectId, { type: "automatic" });
  await page.goBack();
  await expectImage(projectRow(page), AUTOMATIC);
  sheet = await openSheet(page);
  await expect(sheet.getByTestId("project-edit-use-automatic")).toHaveCount(0);
  await expectImage(sheet, AUTOMATIC);
  assert.deepEqual(readFileSync(favicon), Buffer.from(AUTOMATIC, "base64"));
  assert.deepEqual(errors, []);
  console.log("PASS: Chromium chooses and renders a custom project icon and restores the automatic icon.");
} catch (error) {
  console.error("Browser errors:", errors);
  console.error("Recent messages:", sent.map(({ message }) => message.type).slice(-30));
  for (const context of browser?.contexts() ?? []) {
    for (const page of context.pages()) {
      if (!page.isClosed()) console.error((await page.locator("body").innerText()).slice(0, 1200));
    }
  }
  throw error;
} finally {
  try {
    await browser?.close();
    await stop();
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
