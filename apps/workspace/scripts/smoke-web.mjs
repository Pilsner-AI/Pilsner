import assert from "node:assert/strict";
import { once } from "node:events";
import { fork } from "node:child_process";
import { chromium } from "playwright";
import { WebSocketServer } from "ws";

const daemon = new WebSocketServer({ host: "127.0.0.1", port: 0, path: "/ws" });
await once(daemon, "listening");
const daemonPort = daemon.address().port;
const web = fork(new URL("./serve-web.mjs", import.meta.url), {
  env: { ...process.env, PILSNER_WEB_PORT: "0" },
  stdio: ["ignore", "pipe", "inherit", "ipc"],
});
const project = { projectId: "fixture-project", projectDisplayName: "Fixture Orchard",
  projectRootPath: "/tmp/fixture-orchard", projectKind: "directory" };
const workspace = { ...project, id: "fixture-workspace", workspaceDirectory: project.projectRootPath,
  workspaceKind: "directory", name: "Fixture Orchard", activityAt: "2026-12-14T12:00:00Z",
  status: "done", agents: [] };
const pageInfo = { nextCursor: null, prevCursor: null, hasMore: false };
const observed = new Set();
daemon.on("connection", (socket) => {
  const send = (type, payload) => socket.send(JSON.stringify({ type: "session", message: { type, payload } }));
  socket.on("message", (data) => {
    const frame = JSON.parse(data.toString());
    if (frame.type === "hello") {
      assert.equal(frame.protocolVersion, 1);
      observed.add("hello");
      send("status", { status: "server_info", protocolVersion: 1, serverId: "fixture-daemon",
        hostname: "Fixture machine", version: "0.21.3", features: { workspaceMultiplicity: true, projectList: true } });
      return;
    }
    if (frame.type !== "session") return;
    const { requestId, type } = frame.message;
    observed.add(type);
    if (type === "fetch_workspaces_request")
      send("fetch_workspaces_response", { requestId, entries: [], emptyProjects: [project], pageInfo });
    else if (type === "fetch_agents_request")
      send("fetch_agents_response", { requestId, entries: [], pageInfo });
    else if (type === "project.list.request") send("project.list.response", { requestId, projects: [project] });
    else if (type === "fetch_workspace_request") send("fetch_workspace_response", { requestId, workspace, error: null });
  });
});

let browser;
try {
  const [message] = await once(web, "message");
  const webOrigin = `http://127.0.0.1:${message.port}`;
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const page = await browser.newPage();
  const failures = [];
  const external = [];
  page.on("pageerror", (error) => failures.push(error.message));
  await page.route("**/*", (route) => {
    if (route.request().url().startsWith(webOrigin + "/")) return route.continue();
    external.push(route.request().url());
    return route.abort();
  });
  await page.routeWebSocket("**", (route) => {
    if ([`ws://127.0.0.1:${daemonPort}/ws`, `ws://localhost:${daemonPort}/ws`].includes(route.url())) return route.connectToServer();
    external.push(route.url());
    route.close();
  });
  await page.addInitScript((listen) => {
    globalThis.__PASEO_INITIAL_DAEMON_CONNECTION__ = { listen };
  }, `127.0.0.1:${daemonPort}`);
  await page.goto(webOrigin);
  try {
    await page.getByText("Fixture Orchard", { exact: true }).first().waitFor({ timeout: 15_000 });
  } catch (error) {
    console.error("Browser diagnostics:", { observed: [...observed], failures, external,
      body: (await page.locator("body").innerText()).slice(0, 1500) });
    throw error;
  }
  assert.ok(observed.has("hello"));
  assert.ok(observed.has("fetch_workspaces_request"));
  assert.deepEqual(failures, []);
  assert.deepEqual(external, []);
  console.log("Browser rendered the fixture project from the direct daemon protocol without external requests.");
} finally {
  await browser?.close();
  for (const client of daemon.clients) client.terminate();
  daemon.close();
  web.kill();
}
