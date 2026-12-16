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
const root = mkdtempSync(join(tmpdir(), "pilsner-chromium-project-onboarding-"));
const home = join(root, "home");
const project = join(root, "onboarding-project");
const source = join(root, "sample-source");
const tools = join(root, "bin");
const remote = "https://github.com/fixture/atlas-web.git";
const endpoint = join(home, "runtime/endpoint.json");
const password = randomUUID();
mkdirSync(home, { mode: 0o700 });
mkdirSync(project, { mode: 0o700 });
mkdirSync(tools, { mode: 0o700 });
mkdirSync(source, { mode: 0o700 });
const seed = (...args) =>
  execFileSync("git", args, {
    cwd: source, env: { PATH: "/usr/bin:/bin", HOME: home, GIT_CONFIG_NOSYSTEM: "1" },
  });
seed("init", "-q", "-b", "main");
writeFileSync(join(source, "README.md"), "Atlas fixture\n");
seed("add", "README.md");
seed("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Initial commit");
// Only the clone fetch is substituted. The application, daemon and Git all run locally.
writeFileSync(join(tools, "git"), `#!/usr/bin/env python3
import os, sys
args = sys.argv[1:]
if "clone" in args:
    assert args[-4:] in (["clone", "--", "${remote}", "."],
                         ["clone", "--", "git@github.com:fixture/atlas-guide.git", "."])
    args[-2] = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "sample-source")
    os.environ["GIT_ALLOW_PROTOCOL"] = "file"
os.execv("/usr/bin/git", ["git", *args])
`, { mode: 0o700 });
writeFileSync(join(tools, "gh"), `#!/usr/bin/python3
import json, sys
args = sys.argv[1:]
if args[:2] == ["config", "get"]:
    print("ssh")
elif args[:2] == ["repo", "list"]:
    print(json.dumps([dict(id="R_recent",name="recent",nameWithOwner="fixture/recent",
        isPrivate=False,description="Recently updated",updatedAt="2026-01-01T00:00:00Z")]))
elif args[:2] == ["search", "repos"]:
    items = [dict(id=17,name="atlas-guide",fullName="fixture/atlas-guide",
        isPrivate=True,description="Map guide",updatedAt="2026-01-02T00:00:00Z")]
    print(json.dumps(items if "guide" in args else []))
else:
    sys.exit(1)
`, { mode: 0o700 });
writeFileSync(join(home, "password"), password, { mode: 0o600 });
writeFileSync(
  join(home, "config.json"),
  JSON.stringify({
    listen: "127.0.0.1:0",
    passwordFile: join(home, "password"),
    forge: { allowNetwork: true, gh: join(tools, "gh") },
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
      env: { PATH: tools + ":/usr/bin:/bin", HOME: home, TMPDIR: tmpdir() },
      encoding: "utf8",
      timeout: 20_000,
    })
  );
const sockets = [];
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

async function connect(server) {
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

  const isHostSocket = (value) => {
    const url = new URL(value);
    return url.protocol === "ws:" && url.pathname === "/ws" &&
      url.port === new URL(base).port &&
      ["127.0.0.1", "localhost"].includes(url.hostname);
  };
  // The direct form and the saved connection can use different loopback aliases.
  await page.routeWebSocket("**", (route) =>
    isHostSocket(route.url()) ? route.connectToServer() : route.close()
  );
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("websocket", (ws) => {
    if (isHostSocket(ws.url())) sockets.push(ws);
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
  return { context, page };
}


const messages = (bucket, type) => bucket.map(({ message }) => message).filter((message) => message.type === type);
async function waitFor(message) {
  await expect.poll(message, { timeout: 20_000 }).not.toBeUndefined();
  return message();
}

try {
  const server = start();
  assert.deepEqual(cli("project", "list"), []);
  assert.deepEqual(cli("workspace", "list"), []);
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const { page } = await connect(server);
  await page.getByText("Skip setup", { exact: true }).click();
  await expect(page.getByTestId("sidebar-project-empty-state")).toBeVisible();
  const flow = page.getByTestId("add-project-flow");
  if (!(await flow.isVisible())) {
    await page.locator('[data-testid="sidebar-add-project"]:visible').click();
  }
  await expect(flow).toBeVisible();
  await expect(page.getByTestId("add-project-flow-browse")).toHaveCount(0);
  const pathField = page.getByTestId("add-project-flow-input");
  await pathField.fill(project);
  await pathField.press("Enter");
  const add = await waitFor(() => messages(sent, "project.add.request")[0]);
  assert.equal(add.cwd, project);
  const added = await waitFor(() =>
    messages(replies, "project.add.response").find(({ payload }) => payload.requestId === add.requestId)?.payload
  );
  assert.equal(added.error, null);
  assert.equal(added.project.projectRootPath, project);
  const id = added.project.projectId;

  const projectRow = page.locator('[data-testid^="sidebar-project-row-"]:visible')
    .filter({ hasText: "onboarding-project" });
  await expect(projectRow).toHaveCount(1);
  await expect(flow).not.toBeVisible();
  assert.deepEqual(cli("workspace", "list"), []);

  const rowId = await projectRow.getAttribute("data-testid");
  const key = rowId.slice("sidebar-project-row-".length);
  await page.getByTestId("sidebar-project-new-workspace-row-" + key).click();
  await page.getByTestId("new-workspace-launch-trigger").click();
  await page.getByTestId("new-workspace-launch-option-blank").click();
  await page.getByTestId("new-workspace-launch-submit").click();

  const create = await waitFor(() => messages(sent, "workspace.create.request")[0]);
  assert.equal(create.source.kind, "directory");
  assert.equal(create.source.projectId, id);
  assert.equal(create.source.path, project);
  assert.ok(!create.agent, "The renderer must not request an agent");
  const created = await waitFor(() =>
    messages(replies, "workspace.create.response").find(({ payload }) => payload.requestId === create.requestId)?.payload
  );
  assert.equal(created.error, null);
  assert.equal(created.workspace.projectId, id);
  const workspaceId = created.workspace.id;
  const workspaceRow = page.getByTestId("sidebar-workspace-row-" + server.serverId + ":" + workspaceId)
    .filter({ visible: true });
  await expect(workspaceRow).toBeVisible();
  await expect.poll(() => page.url()).toContain(workspaceId);

  const beforeReload = sockets.length;
  await page.reload();
  await expect.poll(() => sockets.length).toBeGreaterThan(beforeReload);
  await expect(workspaceRow).toBeVisible();
  assert.deepEqual(cli("workspace", "list").map(({ id }) => id), [workspaceId]);
  assert.deepEqual(cli("project", "list").map(({ id }) => id), [id]);
  await page.locator('[data-testid="sidebar-add-project"]:visible').click();
  await page.getByTestId("add-project-flow-tab-clone").click();
  await expect(flow.getByText("fixture/recent", { exact: true })).toBeVisible();
  await pathField.fill(remote);
  await expect(page.getByTestId("add-project-flow-location")).toContainText("atlas-web");
  await page.getByTestId("add-project-flow-submit").click();
  const clone = await waitFor(() => messages(sent, "project.github.clone.request")[0]);
  const cloned = await waitFor(() => messages(replies, "project.github.clone.response")
    .find(({ payload }) => payload.requestId === clone.requestId)?.payload);
  assert.equal(cloned.error, null);
  assert.equal(cloned.repo, "fixture/atlas-web");
  assert.equal(cloned.checkoutPath, join(root, "atlas-web"));
  assert.equal(readFileSync(join(cloned.checkoutPath, "README.md"), "utf8"), "Atlas fixture\n");
  const clonedRow = page.locator('[data-testid^="sidebar-project-row-"]:visible')
    .filter({ hasText: "atlas-web" });
  await expect(clonedRow).toHaveCount(1);
  await expect(flow).not.toBeVisible();
  await page.reload();
  await expect(clonedRow).toHaveCount(1);
  assert.equal(messages(sent, "project.github.clone.request").length, 1);
  await page.locator('[data-testid="sidebar-add-project"]:visible').click();
  await page.getByTestId("add-project-flow-tab-clone").click();
  await pathField.fill("guide");
  const match = flow.getByText("fixture/atlas-guide", { exact: true });
  await expect(match).toHaveCount(1);
  await match.click();
  await expect(page.getByTestId("add-project-flow-location")).toContainText("atlas-guide");
  await page.getByTestId("add-project-flow-submit").click();
  const picked = await waitFor(() => messages(sent, "project.github.clone.request")[1]);
  assert.equal(picked.repo, "git@github.com:fixture/atlas-guide.git");
  await expect(page.locator('[data-testid^="sidebar-project-row-"]:visible')
    .filter({ hasText: "atlas-guide" })).toHaveCount(1);
  assert.equal(readFileSync(join(root, "atlas-guide", "README.md"), "utf8"), "Atlas fixture\n");
  assert.deepEqual(cli("workspace", "list").map(({ id }) => id), [workspaceId]);
  assert.equal(messages(sent, "agent.create.request").length, 0);
  assert.equal(messages(sent, "create_agent_request").length, 0);
  assert.deepEqual(errors, []);
  console.log("PASS: Chromium registers a path, opens a blank workspace and clones via URL and the GitHub picker.");
} catch (error) {
  console.error("Browser errors:", errors);
  console.error("Observed protocol:", sent.map(({ message }) => message.type).slice(-30));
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
