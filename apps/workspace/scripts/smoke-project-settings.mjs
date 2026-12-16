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
const root = mkdtempSync(join(tmpdir(), "pilsner-chromium-project-settings-"));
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

const configPath = join(project, "pilsner.json");
const legacyPath = join(project, "paseo.json");
const marker = join(root, "executed");
const sentinel = "touch '" + marker.replaceAll("'", "'\\''") + "'";
const startConfig = {
  worktree: { setup: "echo before", teardown: [sentinel, ""], custom: true },
  scripts: { safe: { command: sentinel, port: "4000", extension: [1, 2] } },
  unrelated: { retained: "exactly" },
};
const oldConfig = JSON.stringify(startConfig, null, 2) + "\n";
const nextSetup = "echo edited\n" + sentinel;

async function openSettings(page) {
  const row = page.locator('[data-testid^="sidebar-project-row-"]')
    .filter({ hasText: "orchard-project", visible: true });
  await expect(row).toHaveCount(1);
  const testId = await row.getAttribute("data-testid");
  await row.click({ button: "right" });
  await page.getByTestId("sidebar-project-menu-open-settings-" +
    testId.slice("sidebar-project-row-".length)).click();
  const input = page.getByTestId("worktree-setup-input");
  await expect(input).toBeEditable();
  return input;
}

try {
  execFileSync("git", ["-C", project, "init", "-q", "-b", "main"], {
    env: { PATH: "/usr/bin:/bin", HOME: home, GIT_CONFIG_NOSYSTEM: "1" },
    timeout: 5000,
  });
  writeFileSync(legacyPath, oldConfig);
  const git = (...args) => execFileSync("git", ["-C", project, "-c", "core.hooksPath=/dev/null",
    "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args], {
    env: { PATH: "/usr/bin:/bin", HOME: home, GIT_CONFIG_NOSYSTEM: "1" },
    timeout: 5000,
  });
  git("add", "paseo.json");
  git("commit", "-qm", "Original project settings");
  const server = start();
  const workspace = cli("workspace", "create", project);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const author = await connect(server, workspace.id);
  const input = await openSettings(author.page);
  await expect(input).toHaveValue(startConfig.worktree.setup);
  const warning = "Commit changes to the project config file";
  await expect(author.page.getByText(warning, { exact: true })).toHaveCount(0);
  await input.fill(nextSetup);
  await author.page.getByTestId("save-button").click();
  await expect.poll(() => existsSync(configPath)).toBe(true);
  const request = sent.find(({ message }) => message.type === "write_project_config_request")?.message;
  assert.ok(request, "Renderer did not send the project config write");
  await expect.poll(() => replies.find(({ message }) =>
    message.type === "write_project_config_response" &&
    message.payload.requestId === request.requestId
  )?.message.payload.ok).toBe(true);
  assert.deepEqual(JSON.parse(readFileSync(configPath, "utf8")), {
    ...startConfig, worktree: { ...startConfig.worktree, setup: nextSetup },
  });
  assert.equal(readFileSync(legacyPath, "utf8"), oldConfig);
  await author.context.close();

  const reopened = await connect(server, workspace.id);
  const reopenedInput = await openSettings(reopened.page);
  await expect(reopenedInput).toHaveValue(nextSetup);
  await expect(reopened.page.getByText(warning, { exact: true })).toBeVisible();
  await expect(reopened.page.getByTestId("worktree-teardown-input")).toHaveValue(sentinel + "\n");
  const external = JSON.stringify({ worktree: { setup: "echo externally edited" } });
  writeFileSync(configPath, external);
  await reopenedInput.fill("echo stale");
  await reopened.page.getByTestId("save-button").click();
  await expect(reopened.page.getByTestId("stale-callout")).toBeVisible();
  assert.equal(readFileSync(configPath, "utf8"), external);
  await reopened.page.getByTestId("stale-callout-action-0").click();
  await expect(reopened.page.getByTestId("worktree-setup-input")).toHaveValue("echo externally edited");
  await reopened.context.close();
  writeFileSync(configPath, "{ invalid");
  const corrupt = await connect(server, workspace.id);
  const row = corrupt.page.locator('[data-testid^="sidebar-project-row-"]')
    .filter({ hasText: "orchard-project", visible: true });
  const id = (await row.getAttribute("data-testid")).slice("sidebar-project-row-".length);
  await row.click({ button: "right" });
  await corrupt.page.getByTestId("sidebar-project-menu-open-settings-" + id).click();
  await expect(corrupt.page.getByTestId("invalid-callout")).toContainText("The project config file couldn't be parsed");
  assert.ok(!existsSync(marker), "Project settings must never run its commands");
  assert.deepEqual(errors, []);
  console.log("PASS: Chromium edits project settings, preserves legacy and untouched fields, and does not run commands.");
} finally {
  try {
    await browser?.close();
    await stop();
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}
