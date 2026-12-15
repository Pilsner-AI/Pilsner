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
const root = mkdtempSync(join(tmpdir(), "pilsner-chromium-labels-"));
const home = join(root, "home");
const project = join(root, "project");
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
  browser,
  page;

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
  page = await context.newPage();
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
          if (message) bucket.push(message);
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
  await expect(row(server, workspace)).toBeVisible();
  return context;
}

const row = (server, id) =>
  page
    .getByTestId("sidebar-workspace-row-" + key(server, id))
    .filter({ visible: true });
const key = (server, id) => server.serverId + ":" + id;
const menuItem = (action, server, id) =>
  page.getByTestId("sidebar-workspace-menu-" + action + "-" + key(server, id));
const workspaceRecord = (id) => cli("workspace", "inspect", id);
const label = "Review Ready";
const displayTitle = "Pinned orchard review";
const labelEntry = () =>
  page.getByTestId("workspace-label-picker-row-" + label);

async function openMenu(server, id) {
  await row(server, id).hover();
  await page
    .getByTestId("sidebar-workspace-kebab-" + key(server, id))
    .filter({ visible: true })
    .click();
}

async function openLabels(server, id) {
  await openMenu(server, id);
  await menuItem("labels", server, id).click();
  await expect(page.getByTestId("workspace-label-picker-create")).toBeEnabled();
}

async function closeMenu(server, id) {
  // Close the root menu as well as any nested label picker.
  await page.keyboard.press("Escape");
  if (await menuItem("pin", server, id).isVisible())
    await page.keyboard.press("Escape");
  await expect(menuItem("pin", server, id)).toBeHidden();
}

async function rename(server, id, text) {
  await openMenu(server, id);
  await menuItem("rename", server, id).click();
  const input = page.getByTestId(
    "sidebar-workspace-rename-input-" + key(server, id)
  );
  await input.fill(text);
  await input.press("Enter");
  await expect(input).toBeHidden();
}

try {
  const host = start();
  const workspace = cli("workspace", "create", project);
  const id = workspace.id;
  const originalTitle = workspaceRecord(id).name;
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const firstProfile = await connect(host, id);

  await openLabels(host, id);
  await page.getByTestId("workspace-label-picker-create").click();
  await page
    .getByTestId("workspace-label-picker-create-name")
    .fill("  Review   Ready  ");
  await page.getByTestId("workspace-label-swatch-emerald").click();
  await page.getByTestId("workspace-label-picker-create-submit").click();
  await expect(labelEntry()).toHaveAttribute("aria-checked", "true");
  await expect.poll(() => workspaceRecord(id).labels).toEqual([label]);
  await closeMenu(host, id);
  await expect(
    row(host, id).getByTestId("workspace-label-chip-" + label)
  ).toBeVisible();

  await rename(host, id, "  " + displayTitle + "  ");
  await expect(row(host, id)).toContainText(displayTitle);
  await expect.poll(() => workspaceRecord(id).title).toBe(displayTitle);
  await openMenu(host, id);
  await menuItem("pin", host, id).click();
  await expect(
    page
      .getByTestId("sidebar-pinned-section")
      .getByTestId("sidebar-workspace-row-" + key(host, id))
  ).toBeVisible();
  await expect.poll(() => Boolean(workspaceRecord(id).pinnedAt)).toBe(true);

  await firstProfile.close();
  await stop();
  const restarted = start();
  assert.equal(restarted.serverId, host.serverId);
  await connect(restarted, id);
  await expect(row(restarted, id)).toContainText(displayTitle);
  await expect(
    row(restarted, id).getByTestId("workspace-label-chip-" + label)
  ).toBeVisible();
  await expect(
    page
      .getByTestId("sidebar-pinned-section")
      .getByTestId("sidebar-workspace-row-" + key(restarted, id))
  ).toBeVisible();
  await openLabels(restarted, id);
  await expect(labelEntry()).toHaveAttribute("aria-checked", "true");
  await labelEntry().click();
  await expect(labelEntry()).toHaveAttribute("aria-checked", "false");
  await expect.poll(() => workspaceRecord(id).labels ?? []).toEqual([]);
  await closeMenu(restarted, id);
  await expect(
    row(restarted, id).getByTestId("workspace-label-chip-" + label)
  ).toHaveCount(0);

  await openMenu(restarted, id);
  await expect(menuItem("pin", restarted, id)).toContainText(/unpin/i);
  await menuItem("pin", restarted, id).click();
  await expect.poll(() => workspaceRecord(id).pinnedAt ?? null).toBeNull();
  // The inline rename editor cancels on empty input; the CLI can reset the title.
  await rename(restarted, id, "");
  assert.equal(workspaceRecord(id).title, displayTitle);
  cli("workspace", "rename", id, "--reset");
  await expect.poll(() => workspaceRecord(id).title ?? null).toBeNull();
  await expect(row(restarted, id)).toContainText(originalTitle);

  const labelWrites = sent.filter(
    ({ type }) => type === "workspace.label.assignment.set.request"
  );
  assert.deepEqual(
    labelWrites.map(({ assigned }) => assigned),
    [true, false]
  );
  assert.ok(
    labelWrites.every(
      ({ workspaceId, label: definition }) =>
        workspaceId === id &&
        definition.name.trim().replace(/\s+/g, " ") === label &&
        definition.color === "emerald"
    )
  );
  assert.deepEqual(errors, []);
  console.log(
    "PASS: Chromium created and unassigned a normalized label, renamed and pinned a workspace, and recovered state after restart."
  );
} catch (error) {
  console.error(
    "Workspace requests:",
    sent.filter(({ type }) => /workspace\.(label|pin|title)/.test(type))
  );
  console.error(
    "Workspace replies:",
    replies.filter(({ type }) => /workspace\.(label|pin|title)/.test(type))
  );
  if (page && !page.isClosed())
    console.error((await page.locator("body").innerText()).slice(0, 2500));
  throw error;
} finally {
  try {
    await browser?.close();
    await stop();
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
