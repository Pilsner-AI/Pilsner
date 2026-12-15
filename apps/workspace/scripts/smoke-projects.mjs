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
const root = mkdtempSync(join(tmpdir(), "pilsner-chromium-projects-"));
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
const sent = [],
  replies = [],
  errors = [];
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

const derivedName = "orchard-project";
const customName = "Orchard planning";
const projectRow = (page, name) =>
  page
    .locator('[data-testid^="sidebar-project-row-"]')
    .filter({ hasText: name, visible: true });
const projectRecord = (id) =>
  cli("project", "list").find((record) => record.id === id);

async function openEditor(page, currentName) {
  const row = projectRow(page, currentName);
  await expect(row).toHaveCount(1);
  const rowId = await row.getAttribute("data-testid");
  const key = rowId.slice("sidebar-project-row-".length);
  await row.click({ button: "right" });
  await page.getByTestId("sidebar-project-menu-open-settings-" + key).click();
  await page.getByRole("button", { name: "Edit project", exact: true }).click();
  const name = page.getByTestId("project-edit-name");
  await expect(name).toBeEditable();
  return name;
}

async function save(page, name, value) {
  await name.fill(value);
  await page.getByTestId("project-edit-save").click();
  await expect(
    page.getByText("Project updated", { exact: true })
  ).toBeVisible();
}

async function acceptedRename(page, start, id, expected) {
  const writes = sent
    .slice(start)
    .filter(
      ({ page: client, message }) =>
        client === page && message.type === "project.rename.request"
    );
  assert.equal(writes.length, 1);
  const { requestId, projectId, customName } = writes[0].message;
  assert.equal(projectId, id);
  assert.equal(customName, expected);
  await expect
    .poll(
      () =>
        replies.find(
          ({ page: client, message }) =>
            client === page &&
            message.type === "project.rename.response" &&
            message.payload.requestId === requestId
        )?.message.payload
    )
    .toMatchObject({
      projectId: id,
      accepted: true,
      error: null,
      customName: expected,
    });
}

try {
  const server = start();
  const workspace = cli("workspace", "create", project);
  const id = workspace.projectId;
  assert.equal(projectRecord(id).name, derivedName);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const author = await connect(server, workspace.id);
  const observer = await connect(server, workspace.id);
  await expect(projectRow(observer.page, derivedName)).toBeVisible();

  const first = await openEditor(author.page, derivedName);
  const renameStart = sent.length;
  await save(author.page, first, "  " + customName + "  ");
  await acceptedRename(author.page, renameStart, id, customName);
  await expect(projectRow(observer.page, customName)).toBeVisible();
  await expect(projectRow(observer.page, derivedName)).toHaveCount(0);
  assert.equal(projectRecord(id).name, customName);

  await author.context.close();
  await observer.context.close();
  await stop();
  const restarted = start();
  assert.equal(restarted.serverId, server.serverId);
  const fresh = await connect(restarted, workspace.id);
  const other = await connect(restarted, workspace.id);
  await expect(projectRow(other.page, customName)).toBeVisible();
  const restored = await openEditor(fresh.page, customName);
  await expect(restored).toHaveValue(customName);
  const resetStart = sent.length;
  await save(fresh.page, restored, "");
  await acceptedRename(fresh.page, resetStart, id, null);
  await expect(projectRow(other.page, derivedName)).toBeVisible();
  await expect(projectRow(other.page, customName)).toHaveCount(0);
  assert.equal(projectRecord(id).name, derivedName);
  assert.deepEqual(errors, []);
  console.log(
    "PASS: Chromium renamed a sidebar project, synchronized another client, persisted across restart, and restored the derived name."
  );
} catch (error) {
  console.error(
    "Project requests:",
    sent
      .map(({ message }) => message)
      .filter(({ type }) => type === "project.rename.request")
  );
  console.error(
    "Project replies:",
    replies
      .map(({ message }) => message)
      .filter(({ type }) =>
        ["project.rename.response", "project.update"].includes(type)
      )
      .slice(-10)
  );
  for (const context of browser?.contexts() ?? []) {
    for (const page of context.pages()) {
      if (!page.isClosed())
        console.error((await page.locator("body").innerText()).slice(0, 1500));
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
