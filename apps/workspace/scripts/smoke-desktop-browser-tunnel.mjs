import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [executable, binary] = process.argv.slice(2);
assert.ok(executable && binary);
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-desktop-tunnel-"));
const home = join(root, "host");
const fixtures = [];
let app, env;
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args],
  { env, timeout: 30000, encoding: "utf8" }));
const waitFor = async (test, message) => {
  for (let i = 0; i < 120; i++) {
    if (await test()) return;
    await delay(100);
  }
  assert.fail(message);
};
async function fixture(label) {
  let requests = 0;
  const server = createServer((_request, response) => {
    requests++;
    response.setHeader("Content-Type", "text/html");
    response.end(`<title>${label}</title><p>${label}</p>`);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  fixtures.push(server);
  const listen = "127.0.0.1:" + server.address().port;
  return { url: "http://" + listen, listen, requests: () => requests };
}
async function attach(page, url, partition, expected) {
  return page.evaluate(async ({ url, partition, expected }) => {
    const view = document.createElement("webview");
    view.partition = partition;
    view.src = url;
    const result = Promise.withResolvers();
    view.addEventListener("did-attach", () => {
      if (!expected) result.resolve({ attached: true });
    }, { once: true });
    view.addEventListener("dom-ready", () => {
      if (expected) result.resolve({ attached: true, id: view.getWebContentsId() });
    }, { once: true });
    view.addEventListener("did-fail-load", event => {
      result.resolve({ attached: true, error: event.errorDescription });
    }, { once: true });
    document.body.append(view);
    const timer = setTimeout(() => result.resolve({ attached: false }), expected ? 9000 : 1000);
    try { return await result.promise; }
    finally {
      clearTimeout(timer);
      if (!expected) view.remove();
    }
  }, { url, partition, expected });
}
try {
  const allowed = await fixture("Routed fixture");
  const unlisted = await fixture("Unlisted fixture");
  env = {
    ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
    XDG_CONFIG_HOME: join(root, "config"), XDG_DATA_HOME: join(root, "data"),
    XDG_CACHE_HOME: join(root, "cache"),
    PILSNER_BROWSER_TUNNEL_TARGETS: allowed.listen,
  };
  delete env.PILSNER_DESKTOP_RENDERER;
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  app = await _electron.launch({ executablePath: executable, env, timeout: 45000 });
  const page = await app.firstWindow();
  await page.locator("#root").waitFor();
  const endpoint = JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
  const project = join(root, "Orchard");
  mkdirSync(project);
  const workspace = cli("workspace", "create", project);
  await page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: "Orchard", visible: true }).first().click();
  const input = { serverId: endpoint.serverId, target: endpoint.listen };
  const ensure = (page, value) => page.evaluate(input => window.paseoDesktop.browser.ensureHostProxy(input), value);
  await assert.rejects(ensure(page, { ...input, target: unlisted.listen }), /target refused/);
  await assert.rejects(ensure(page, { ...input, serverId: "another-host" }), /target refused/);
  await assert.rejects(ensure(page, { ...input, profileSlug: "unknown" }), /target refused/);

  // The app renderer owns the control socket and responds to the main process ticket event.
  // Opening the Browser tab exercises real renderer routing selection, not a synthetic ticket.
  await page.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().click();
  await page.getByRole("menuitem", { name: /Browser/i }).first().click();
  const address = page.getByRole("textbox", { name: "Browser URL" }).filter({ visible: true }).first();
  const view = page.locator('webview[data-registered-partition^="persist:paseo-browser-host-"]').first();
  await view.waitFor({ state: "attached", timeout: 15000 });
  const status = await page.evaluate(id => window.paseoDesktop.browser.getHostProxyStatus(id), endpoint.serverId);
  assert.equal(status.status, "ready");
  const partition = status.profilePartitions.default;
  assert.match(partition, /^persist:paseo-browser-host-[0-9a-f]{16}$/);
  await address.fill(allowed.url);
  await address.press("Enter");
  await waitFor(() => allowed.requests() > 0, "the selected routed guest loads through the daemon");
  const routedId = await view.evaluate(el => el.getWebContentsId());
  const guestEval = code => app.evaluate(({ webContents }, [id, code]) =>
    webContents.fromId(id).executeJavaScript(code, true), [routedId, code]);
  const proxyRule = await app.evaluate(({ webContents }, [id, url]) =>
    webContents.fromId(id).session.resolveProxy(url), [routedId, allowed.url]);
  assert.match(proxyRule, /^SOCKS5 127\.0\.0\.1:[1-9][0-9]*$/);
  assert.equal(await guestEval("typeof window.paseoDesktop"), "undefined");
  await guestEval("localStorage.marker = 'routed'");
  const direct = await attach(page, allowed.url, "persist:paseo-browser", true);
  assert.ok(direct.id);
  assert.equal(await app.evaluate(({ webContents }, id) =>
    webContents.fromId(id).executeJavaScript("localStorage.getItem('marker')"), direct.id), null);
  assert.equal(await guestEval(`fetch(${JSON.stringify(unlisted.url)}).then(() => true, () => false)`), false);
  assert.equal(unlisted.requests(), 0);
  console.log("PASS: packaged browser selection uses the Rust tunnel; unlisted targets never receive direct requests and routed storage is separate.");

  const next = app.waitForEvent("window", { timeout: 15000, predicate: candidate =>
    candidate.url().startsWith("pilsner-app://") });
  await app.evaluate(({ Menu }) => Menu.getApplicationMenu().getMenuItemById("new-window").click());
  const sibling = await next;
  await sibling.locator("#root").waitFor();
  await assert.rejects(ensure(sibling, input), /another window/);
  assert.equal((await attach(sibling, allowed.url, partition, false)).attached, false);
  assert.equal(await sibling.evaluate(id => window.paseoDesktop.browser.getHostProxyStatus(id), endpoint.serverId), null);
  await assert.rejects(sibling.evaluate(input => window.paseoDesktop.browser.registerAttachedBrowser(input), {
    browserId: randomUUID(), serverId: endpoint.serverId, workspaceId: workspace.id,
    webContentsId: routedId, partition,
  }));
  console.log("PASS: a second registered desktop window cannot claim, attach, inspect, or register the routed partition.");

  const beforeStop = allowed.requests();
  cli("daemon", "stop");
  await waitFor(async () => (await page.evaluate(id =>
    window.paseoDesktop.browser.getHostProxyStatus(id), endpoint.serverId))?.status !== "ready",
  "the partition observes daemon revocation");
  assert.equal(await guestEval(`fetch(${JSON.stringify(allowed.url + "/after-stop")}).then(() => true, () => false)`), false);
  assert.equal(allowed.requests(), beforeStop);
  assert.equal((await attach(page, allowed.url, partition, false)).attached, false);
  console.log("PASS: revoking the daemon connection blocks the existing guest and refuses new attachments.");

  await page.evaluate(id => window.paseoDesktop.browser.releaseHostProxy(id), endpoint.serverId);
  await waitFor(() => app.evaluate(({ webContents }, id) => !webContents.fromId(id), routedId),
    "releasing the owner closes its routed guest");
  assert.equal((await attach(page, allowed.url, partition, false)).attached, false);
  assert.equal(unlisted.requests(), 0);
  console.log("PASS: release tears down the SOCKS route and guest; a stale partition cannot attach or fall back.");
} finally {
  if (app) await app.close();
  try { cli("daemon", "stop"); } catch {}
  for (const server of fixtures) server.close();
  rmSync(root, { recursive: true, force: true });
}
