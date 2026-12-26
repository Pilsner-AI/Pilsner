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
const root = mkdtempSync(join(tmpdir(), "pilsner-browser-profiles-"));
const home = join(root, "host");
const env = {
  ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
  XDG_CONFIG_HOME: join(root, "config"), XDG_DATA_HOME: join(root, "data"),
  XDG_CACHE_HOME: join(root, "cache"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args],
  { env, timeout: 30000, encoding: "utf8" }));
let posted;
const fixture = createServer(async (request, response) => {
  if (request.url === "/blocked-redirect") {
    response.writeHead(302, { location: "pilsner-app://workspace/settings/about" }).end();
    return;
  }
  if (request.url === "/post") {
    let body = "";
    for await (const bytes of request) body += bytes;
    posted = { method: request.method, body };
  }
  response.setHeader("Content-Type", "text/html");
  response.end("<title>Profile fixture</title><input id='entry'><p>Offline browser fixture</p>");
});
const waitFor = async (test, message) => {
  for (let i = 0; i < 120; i++) {
    if (await test()) return;
    await delay(100);
  }
  assert.fail(message);
};

let app, page, serverId, workspaceId;
const browser = (method, input) => page.evaluate(([method, input]) =>
  window.paseoDesktop.browser[method](input), [method, input]);
const openApp = async () => {
  app = await _electron.launch({ executablePath: executable, env, timeout: 45000 });
  page = await app.firstWindow();
  await page.locator("#root").waitFor();
  await page.waitForFunction(() => Boolean(window.paseoDesktop?.browser?.listProfiles));
};
const guestEval = (id, code) => app.evaluate(({ webContents }, [id, code]) =>
  webContents.fromId(id).executeJavaScript(code, true), [id, code]);
const attach = async (url, partition, id = randomUUID(), workspace = workspaceId) => {
  const guest = await page.evaluate(async ({ url, partition, id }) => {
    const view = document.createElement("webview");
    view.setAttribute("partition", partition);
    view.setAttribute("allowpopups", "true");
    view.dataset.fixtureId = id;
    view.style.cssText = "position:fixed;top:80px;left:200px;width:400px;height:240px;z-index:5000";
    view.src = url;
    const loaded = new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error("Guest never loaded")), 10000);
      view.addEventListener("dom-ready", () => {
        clearTimeout(timeout);
        resolve(view.getWebContentsId());
      }, { once: true });
    });
    document.body.append(view);
    return loaded;
  }, { url, partition, id });
  await browser("registerAttachedBrowser", {
    partition, browserId: id, serverId, workspaceId: workspace, webContentsId: guest,
  });
  return { id, guest };
};
try {
  mkdirSync(home, { mode: 0o700 });
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  fixture.listen(0, "127.0.0.1");
  await once(fixture, "listening");
  const url = "http://127.0.0.1:" + fixture.address().port;
  await openApp();
  ({ serverId } = JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8")));
  const projects = ["Orchard", "Garden"].map(name => {
    const path = join(root, name);
    mkdirSync(path);
    return cli("workspace", "create", path);
  });
  workspaceId = projects[0].id;
  const alternateWorkspace = projects[1].id;

  const created = await browser("createProfile", { name: "Work" });
  assert.equal(created.ok, true);
  const { slug } = created.profile;
  const work = "persist:paseo-profile-" + slug;
  const defaultPartition = "persist:paseo-browser";
  const first = await attach(url, defaultPartition);
  const isolated = await attach(url, work);
  const sibling = await attach(url, defaultPartition, randomUUID(), alternateWorkspace);
  await guestEval(first.guest, "localStorage.marker = 'default'; document.cookie = 'fixture=default'");
  assert.deepEqual(await guestEval(isolated.guest, "[localStorage.getItem('marker'), document.cookie]"), [null, ""]);
  await guestEval(isolated.guest, "localStorage.marker = 'work'; document.cookie = 'fixture=work'");
  assert.equal(await guestEval(sibling.guest, "localStorage.marker"), "default");
  await assert.rejects(browser("registerAttachedBrowser", {
    partition: work, browserId: first.id, serverId, workspaceId, webContentsId: first.guest,
  }));
  await assert.rejects(browser("registerAttachedBrowser", {
    partition: defaultPartition, browserId: first.id,
    serverId, workspaceId: alternateWorkspace, webContentsId: first.guest,
  }));
  const inventoryIds = async workspace => {
    const data = await page.evaluate(([workspace, serverId]) =>
      window.paseoDesktop.browser.executeAutomationCommand({
        requestId: "fixture", workspaceId: workspace, command: { command: "list_tabs" },
      }, { serverId }), [workspace, serverId]);
    assert.equal(data.ok, true);
    return data.result.tabs.map(tab => tab.browserId).sort();
  };
  assert.deepEqual(await inventoryIds(workspaceId), [first.id, isolated.id].sort());
  assert.deepEqual(await inventoryIds(alternateWorkspace), [sibling.id]);
  console.log("PASS: named profiles isolate browser storage; workspace inventory refuses cross-partition and cross-workspace reassignment.");

  await browser("setWorkspaceActiveBrowser", { serverId, workspaceId, browserId: first.id });
  const capture = id => page.evaluate(({ id }) => window.paseoDesktop.browser.captureElement(
    id, { x: 0, y: 0, width: 50, height: 30 },
  ), { id });
  const screenshot = await capture(first.id);
  assert.match(screenshot, /^data:image\/png;base64,/);
  const size = await app.evaluate(({ nativeImage }, value) => nativeImage.createFromDataURL(value).getSize(),
    screenshot);
  assert.deepEqual(size, { width: 50, height: 30 });
  assert.equal(await capture(sibling.id), null);
  assert.equal(await page.evaluate(id => window.paseoDesktop.browser.captureElement(
    id, { x: 0, y: 0, width: 5000, height: 3000 },
  ), first.id), null);
  assert.equal(await browser("copyElement", { text: "Fixture region", imageDataUrl: screenshot }), true);
  assert.deepEqual(await app.evaluate(async ({ clipboard, nativeImage }) => {
    const [item] = await clipboard.read();
    const image = await item.getType("image/png");
    return {
      text: await clipboard.readText(),
      size: nativeImage.createFromBuffer(Buffer.from(await image.arrayBuffer())).getSize(),
    };
  }), { text: "Fixture region", size });
  assert.equal(await browser("copyElement", { imageDataUrl: "data:image/svg+xml;base64,PHN2Zz4=" }), false);
  assert.equal(await app.evaluate(({ clipboard }) => clipboard.readText()), "Fixture region");
  console.log("PASS: native capture crops the selected guest, refuses another workspace, and copies PNG plus text.");

  await page.evaluate(() => {
    window.fixtureEvents = [];
    for (const name of ["browser-new-tab-request", "browser-shortcut", "browser-shortcut-input"]) {
      window.paseoDesktop.events.on(name, payload => window.fixtureEvents.push({ name, payload }));
    }
  });
  await guestEval(first.guest, `window.open(${JSON.stringify(url + "/new-tab")}, "_blank", "noopener"); true`);
  await waitFor(() => page.evaluate(id => window.fixtureEvents.some(({ name, payload }) =>
    name === "browser-new-tab-request" && payload.sourceBrowserId === id &&
    payload.url.endsWith("/new-tab")), first.id), "safe popup requests a tab in its browser workspace");
  await guestEval(first.guest, `window.open("pilsner-app://workspace/settings/about");
     document.querySelector("#entry").focus(); true`);
  const permissions = await guestEval(first.guest,
    'Notification.requestPermission().catch(() => "denied")');
  assert.equal(permissions, "denied");
  assert.equal(await guestEval(first.guest, "typeof process + ':' + typeof window.paseoDesktop"), "undefined:undefined");
  assert.equal(await guestEval(first.guest,
    'navigator.clipboard.writeText("guest-write").then(() => true, () => false)'), true);
  assert.equal(await guestEval(first.guest,
    'navigator.clipboard.readText().then(() => true, () => false)'), false);
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "guest-write");
  await guestEval(first.guest, `location.assign(${JSON.stringify(url + "/blocked-redirect")}); true`);
  await delay(250);
  assert.notEqual(new URL(page.url()).pathname, "/settings/about");
  assert.ok((await app.evaluate(({ webContents }, id) => webContents.fromId(id).getURL(), first.guest)).startsWith(url));
  console.log("PASS: guest permissions and native access are denied; safe HTTP opens request a workspace tab and app-origin redirects stay blocked.");

  const popupPending = app.waitForEvent("window", { timeout: 12000 });
  await guestEval(first.guest, `
    window.popupMessage = null;
    window.addEventListener("message", event => { window.popupMessage = event.data; });
    window.fixturePopup = window.open(${JSON.stringify(url + "/popup")}, "fixture-popup", "popup,width=440,height=320");
    true
  `);
  const popup = await popupPending;
  await popup.waitForURL(url + "/popup");
  const popupWindow = await app.browserWindow(popup);
  const hostWindow = await app.browserWindow(page);
  assert.equal(await popupWindow.evaluate(win => win.getParentWindow()?.id),
    await hostWindow.evaluate(win => win.id));
  assert.deepEqual(await popup.evaluate(() => [
    localStorage.marker, typeof window.paseoDesktop, typeof process, Boolean(window.opener),
  ]), ["default", "undefined", "undefined", true]);
  await popup.evaluate(() => window.opener.postMessage("fixture reply", location.origin));
  await waitFor(async () => await guestEval(first.guest, "window.popupMessage") === "fixture reply",
    "popup postMessage reaches its browser opener");
  assert.equal(await guestEval(first.guest, `
    window.open(${JSON.stringify(url + "/second")}, "fixture-popup", "popup,width=440,height=320") === window.fixturePopup
  `), true);
  await popup.waitForURL(url + "/second");
  assert.equal(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().length), 2);
  await popup.evaluate(() => { location.assign("pilsner-app://workspace/settings/about"); });
  await delay(200);
  assert.equal(popup.url(), url + "/second");
  await popup.evaluate(() => window.close());
  await waitFor(() => popup.isClosed(), "popup can close itself");
  const postPending = app.waitForEvent("window", { timeout: 12000 });
  await guestEval(first.guest, `
    const form = document.createElement("form");
    Object.assign(form, { target: "_blank", method: "post", action: ${JSON.stringify(url + "/post")} });
    const data = document.createElement("input");
    Object.assign(data, { name: "fixture", value: "opaque value" });
    form.append(data);
    document.body.append(form);
    form.submit();
    true
  `);
  const postPopup = await postPending;
  await postPopup.waitForURL(url + "/post");
  assert.deepEqual(posted, { method: "POST", body: "fixture=opaque+value" });
  await postPopup.close();
  console.log("PASS: real browser popups keep their guest profile, opener, named reuse, and POST payload.");

  const focused = await browser("focus", first.id);
  assert.equal(focused, true);
  assert.equal(await browser("focus", randomUUID()), false);
  await app.evaluate(({ webContents }, id) => {
    const guest = webContents.fromId(id);
    guest.sendInputEvent({ type: "keyDown", keyCode: "L", modifiers: ["control"] });
    guest.sendInputEvent({ type: "keyUp", keyCode: "L", modifiers: ["control"] });
  }, first.guest);
  await waitFor(() => page.evaluate(id => window.fixtureEvents.some(({ name, payload }) =>
    name === "browser-shortcut" && payload.browserId === id && payload.action === "focus-url"), first.id),
  "Ctrl+L routes from the focused guest back to its window");
  await browser("setShortcutPolicy", {
    menuPrefixes: [],
    prefixes: [{ alt: false, code: "KeyK", control: true, meta: false, shift: false }],
  });
  await guestEval(first.guest,
    'window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", code: "KeyK", ctrlKey: true })); true');
  assert.equal(await page.evaluate(() => window.fixtureEvents.some(({ name }) =>
    name === "browser-shortcut-input")), false);
  await app.evaluate(({ webContents }, id) => {
    const guest = webContents.fromId(id);
    guest.sendInputEvent({ type: "keyDown", keyCode: "K", modifiers: ["control"] });
    guest.sendInputEvent({ type: "keyUp", keyCode: "K", modifiers: ["control"] });
  }, first.guest);
  await waitFor(() => page.evaluate(id => window.fixtureEvents.some(({ name, payload }) =>
    name === "browser-shortcut-input" && payload.browserId === id && payload.code === "KeyK"), first.id),
  "a real guest key event matches the owning renderer's policy");
  console.log("PASS: guest focus, Ctrl+L and configured shortcuts route to the owner; a synthetic guest event is ignored.");

  await app.close();
  app = undefined;
  await openApp();
  assert.deepEqual(await browser("listProfiles"), [created.profile]);
  const reopenedDefault = await attach(url, defaultPartition);
  const reopenedWork = await attach(url, work);
  assert.equal(await guestEval(reopenedDefault.guest, "localStorage.marker"), "default");
  assert.equal(await guestEval(reopenedWork.guest, "localStorage.marker"), "work");
  await browser("clearProfile", { slug });
  await waitFor(async () => await guestEval(reopenedWork.guest, "localStorage.getItem('marker')") === null,
    "the named profile clears");
  assert.equal(await guestEval(reopenedDefault.guest, "localStorage.marker"), "default");
  assert.deepEqual(await browser("removeProfile", { slug }), { ok: true });
  assert.deepEqual(await browser("listProfiles"), []);
  console.log("PASS: the profile catalog and storage survive relaunch, and clear/remove leave other profile storage intact.");
} finally {
  if (app) await app.close();
  try { cli("daemon", "stop"); } catch {}
  fixture.close();
  rmSync(root, { recursive: true, force: true });
}
