import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [desktop, binary, mode] = process.argv.slice(2);
assert.ok(desktop && binary, "Pass the packaged desktop and its Rust CLI");
const require = createRequire(import.meta.url);
const { _electron } = require("playwright");
const { WebSocket } = require("ws");
const profile = mkdtempSync(join(tmpdir(), "pilsner-browser-inventory-"));
const home = join(profile, "host");
const env = { ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "1",
  XDG_CONFIG_HOME: join(profile, "config"), XDG_CACHE_HOME: join(profile, "cache"),
  XDG_DATA_HOME: join(profile, "data") };
delete env.PILSNER_DESKTOP_RENDERER;
const observeEnabled = mode === "--observe" || mode === "--click";
env.PILSNER_DESKTOP_BROWSER_AUTOMATION = observeEnabled ? "1" : "0";
env.PILSNER_DESKTOP_BROWSER_ACTIONS = mode === "--click" ? "1" : "0";
const cli = (...args) => JSON.parse(execFileSync(binary, ["--home", home, "--json", ...args],
  { env, timeout: 20000, encoding: "utf8" }));
let unloadRequested = false;
const guest = createServer((request, response) => {
  if (request.url === "/unload-requested") {
    unloadRequested = true;
    response.writeHead(204).end();
    return;
  }
  response.setHeader("Content-Type", "text/html");
  if (request.url === "/noise") {
    response.end(`<!doctype html><title>Oversize screenshot fixture</title>
      <canvas width="700" height="550"></canvas><script>
      const context = document.querySelector("canvas").getContext("2d");
      const image = context.createImageData(700, 550);
      for (let i = 0; i < image.data.length; i += 4) {
        image.data[i] = Math.random() * 256;
        image.data[i + 1] = Math.random() * 256;
        image.data[i + 2] = Math.random() * 256;
        image.data[i + 3] = 255;
      }
      context.putImageData(image, 0, 0);
      requestAnimationFrame(() => requestAnimationFrame(() => {
        document.body.append("Noise frame is ready");
      }));
      </script>`);
    return;
  }
  response.end(`<!doctype html><title>Disposable browser inventory fixture</title>
    <style>html{background:#159652}</style><h1>Local page</h1><button>Fixture control</button>
    <button id="alert">Show fixture alert</button><button id="confirm">Show fixture confirm</button>
    <button id="prompt">Show fixture prompt</button><button id="beforeunload">Show fixture beforeunload</button><input type=password value=fixture-password><p></p>
    <script>document.querySelector("button").addEventListener("click", event => {
      document.querySelector("p").textContent = event.isTrusted ? "Trusted click received" : "Untrusted click received";
    });
    document.querySelector("#alert").onclick = () => {
      alert("Local alert");
      document.querySelector("p").textContent = "Alert returned";
    };
    document.querySelector("#confirm").onclick = () => {
      const accepted = confirm("Local confirm");
      document.querySelector("p").textContent = "Confirm returned " + accepted;
    };
    document.querySelector("#prompt").onclick = () => {
      try {
        const value = prompt("Local prompt", "Fixture default");
        document.querySelector("p").textContent = "Prompt returned " + value;
      } catch (error) {
        document.querySelector("p").textContent = "Prompt threw " + error.message;
      }
    };
    document.querySelector("#beforeunload").onclick = () => {
      window.addEventListener("beforeunload", event => {
        if (navigator.userActivation.hasBeenActive) navigator.sendBeacon("/unload-requested");
        event.preventDefault();
        event.returnValue = true;
      }, { once: true });
      document.querySelector("p").textContent = "Unload attempted";
      location.href = "/left-fixture";
    };
    </script>`);
});
let app;
let socket;
try {
  mkdirSync(home, { mode: 0o700 });
  const paths = ["Orchard", "Garden"].map(name => join(profile, name));
  for (const path of paths) mkdirSync(path);
  writeFileSync(join(home, "config.json"), JSON.stringify({
    listen: "127.0.0.1:0",
    providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
      .map(name => [name, { disabled: true, probe: false }])),
  }), { mode: 0o600 });
  guest.listen(0, "127.0.0.1");
  await once(guest, "listening");
  const localUrl = `http://127.0.0.1:${guest.address().port}/fixture`;
  app = await _electron.launch({ executablePath: desktop, args: ["--ozone-platform=x11"], env, timeout: 45000 });
  const page = await app.firstWindow({ timeout: 90000 });
  page.setDefaultTimeout(30000);
  const { listen, serverId } = JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
  const [target, other] = paths.map(path => cli("workspace", "create", path));
  const workspaceRow = name => page.locator('[data-testid^="sidebar-workspace-row-"]')
    .filter({ hasText: name, visible: true }).first();
  const targetRow = workspaceRow("Orchard");
  const address = page.getByRole("textbox", { name: "Browser URL" });
  async function inspectRenderer() {
    console.error("Renderer URL", page.url());
    console.error("Electron browser state", await page.evaluate(() => [...document.querySelectorAll("webview")]
      .map(guest => ({ partition: guest.getAttribute("partition"), src: guest.getAttribute("src"),
        registered: guest.dataset.registeredPartition, url: (() => { try { return guest.getURL(); } catch { return null; } })() }))));
    console.error((await page.locator("body").ariaSnapshot()).slice(-5000));
  }
  try {
    await targetRow.click();
    await page.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().click();
    await page.getByRole("menuitem", { name: /Browser/i }).first().click();
    await page.locator("webview[data-registered-partition]").first().waitFor({ state: "attached" });
    await page.waitForFunction(() => {
      const view = document.querySelector("webview[data-registered-partition]");
      try { return view?.getURL() === "about:blank" && !view.isLoading(); }
      catch { return false; }
    });
    await address.fill(localUrl);
    await address.press("Enter");
  } catch (error) {
    await inspectRenderer();
    throw error;
  }
  const credential = readFileSync(join(home, "runtime/local-credential"), "utf8").trim();
  socket = new WebSocket(`ws://${listen}/ws`);
  await once(socket, "open");
  const frames = [];
  socket.on("message", raw => frames.push(JSON.parse(raw.toString())));
  socket.send(JSON.stringify({ type: "hello", clientType: "cli", clientId: "browser-inventory-smoke",
    protocolVersion: 1, auth: { kind: "localCredential", token: credential } }));
  let seq = 0;
  async function query(message) {
    const requestId = String(++seq);
    socket.send(JSON.stringify({ type: "session", message: { ...message, requestId } }));
    for (let i = 0; i < 150; i++) {
      const reply = frames.find(frame => frame.message?.payload?.requestId === requestId);
      if (reply) return reply.message;
      await delay(50);
    }
    throw new Error("No inventory response");
  }
  async function inventory(workspaceId) {
    const reply = await query({ type: "browser.tabs.list.request", workspaceId });
    assert.equal(reply.type, "browser.tabs.list.response");
    return reply.payload.tabs;
  }
  let tabs;
  for (let attempt = 0; attempt < 40; attempt++) {
    tabs = await inventory(target.id);
    if (tabs.some(tab => tab.title === "Disposable browser inventory fixture")) break;
    await delay(100);
  }
  if (tabs.length !== 1 || tabs[0]?.url !== localUrl) {
    await inspectRenderer();
  }
  assert.equal(tabs.length, 1);
  assert.equal(tabs[0].url, localUrl);
  assert.equal(tabs[0].title, "Disposable browser inventory fixture");
  assert.equal(tabs[0].workspaceId, target.id);
  assert.deepEqual(await inventory(other.id), []);
  console.log("PASS: packaged Electron reported the local page only in its owning Rust workspace");
  const browserId = tabs[0].browserId;
  const observe = (command, args = {}, workspaceId = target.id) => query({
    type: "browser.automation.request", workspaceId,
    command: { command, args: command === "new_tab" ? args : { browserId, ...args } },
  });
  if (!observeEnabled) {
    assert.equal((await observe("snapshot")).payload.code, "browser_no_host");
    assert.equal((await observe("screenshot")).payload.code, "browser_no_host");
    console.log("PASS: the Desktop does not advertise or serve snapshots or screenshots by default");
  } else {
    const snapshot = await observe("snapshot");
    assert.equal(snapshot.type, "browser.automation.response");
    const result = snapshot.payload.result;
    assert.equal(result.format, "aria-yaml");
    assert.equal(result.workspaceId, target.id);
    assert.equal(result.url, localUrl);
    assert.match(result.snapshot, /heading "Local page"/);
    assert.match(result.snapshot, /button "Fixture control".*@e\d+/);
    assert.doesNotMatch(result.snapshot, /fixture-password/);
    const waiting = await observe("wait", { text: "Fixture control", timeoutMs: 200 });
    assert.equal(waiting.payload.result?.matched, "text");
    assert.equal((await observe("wait", { url: "/fixture", timeoutMs: 200 })).payload.result?.matched, "url");
    assert.equal((await observe("wait", { text: "Absent", timeoutMs: 100 })).payload.code, "browser_timeout");
    console.log("PASS: Rust relays a real ARIA snapshot plus bounded text and URL waits");
    const capture = await observe("screenshot", { fullPage: false });
    const image = capture.payload.result;
    assert.equal(capture.type, "browser.automation.response");
    assert.equal(image?.mimeType, "image/png", JSON.stringify(capture.payload));
    assert.equal(image.browserId, browserId);
    const png = Buffer.from(image.dataBase64, "base64");
    assert.ok(png.length > 0 && png.length <= 180 * 1024);
    assert.equal(png.readUInt32BE(16), image.width);
    assert.equal(png.readUInt32BE(20), image.height);
    const pixel = await page.evaluate(async base64 => {
      const bytes = Uint8Array.from(atob(base64), c => c.charCodeAt(0));
      const picture = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
      const canvas = new OffscreenCanvas(picture.width, picture.height);
      const ctx = canvas.getContext("2d");
      ctx.drawImage(picture, 0, 0);
      return [...ctx.getImageData(picture.width - 4, picture.height - 4, 1, 1).data];
    }, image.dataBase64);
    assert.deepEqual(pixel, [21, 150, 82, 255]);
    console.log("PASS: Rust relays real selected guest viewport pixels in a bounded PNG");
    assert.equal((await observe("screenshot", { fullPage: true })).payload.code, "invalid_request");
    assert.equal((await observe("screenshot", {}, other.id)).payload.code, "browser_tab_not_found");
    const ref = /button "Fixture control".*(@e\d+)/.exec(result.snapshot)?.[1];
    assert.ok(ref);
    const unsupported = [
      ["new_tab", { url: localUrl }], ["close_tab", {}],
      ["navigate", { url: localUrl }], ["back", {}], ["forward", {}], ["reload", {}],
      ["fill", { ref, value: "fixture" }], ["type", { ref, text: "fixture" }],
      ["keypress", { ref, key: "A" }], ["select", { ref, value: "fixture" }],
      ["hover", { ref }], ["drag", { sourceRef: ref, targetRef: ref }],
      ["scroll", { deltaX: 0, deltaY: 20 }], ["resize", { width: 320, height: 240 }],
      ["logs", { maxEntries: 1 }], ["evaluate", { function: "() => document.title" }],
      ["upload", { ref, filePaths: [join(profile, "not-a-fixture-upload")] }],
    ];
    for (const [command, args] of unsupported) {
      assert.equal((await observe(command, args)).payload.code, "invalid_request", command);
    }
    const refusalCodes = await page.evaluate(async ({ workspaceId, browserId, serverId, unsupported }) => {
      const codes = [];
      for (const [command, args] of [...unsupported, ["screenshot", { fullPage: true }]]) {
        const reply = await window.paseoDesktop.browser.executeAutomationCommand({
          type: "browser.automation.execute.request", requestId: "unsupported-" + command, workspaceId,
          command: { command, args: command === "new_tab" ? args : { browserId, ...args } },
        }, { serverId, uploadRoot: null });
        codes.push(reply.error?.code);
      }
      return codes;
    }, { workspaceId: target.id, browserId, serverId, unsupported });
    assert.deepEqual(refusalCodes, Array(unsupported.length + 1).fill("browser_unsupported"));
    console.log("PASS: Rust and Desktop reject all 17 unsupported pinned commands and full-page capture");
    if (mode === "--click") {
      await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].focus());
      assert.equal((await observe("click", { ref, button: "right" })).payload.code, "invalid_request");
      assert.equal((await observe("click", { ref }, other.id)).payload.code, "browser_tab_not_found");
      assert.equal((await observe("click", { ref: "@e999999999" })).payload.code, "browser_stale_ref");
      assert.equal((await observe("snapshot")).type, "browser.automation.response");
      const clicked = await observe("click", { ref });
      assert.deepEqual(clicked.payload.result, { command: "click", browserId, ref });
      assert.equal((await observe("wait", { text: "Trusted click received", timeoutMs: 1000 })).payload.result?.matched, "text");
      assert.equal((await observe("click", { ref })).payload.code, "browser_stale_ref");
      console.log("PASS: opt-in Rust click sends trusted input to the selected guest and consumes the snapshot.");

      assert.equal((await observe("snapshot")).type, "browser.automation.response");
      await address.focus();
      await address.dispatchEvent("compositionstart", { bubbles: true, data: "composing" });
      assert.equal((await observe("click", { ref })).payload.code, "browser_denied");
      await address.dispatchEvent("compositionend", { bubbles: true, data: "" });
      console.log("PASS: a composing workspace input rejects the browser click.");
      const dialogCases = [
        { label: "alert", message: "Local alert", action: "accepted", text: "Alert returned" },
        { label: "confirm", message: "Local confirm", action: "dismissed", text: "Confirm returned false" },
        { label: "prompt", message: "Local prompt", action: "dismissed", text: "Prompt returned null" },
        { label: "beforeunload" },
      ];
      for (const { label, message, action, text } of dialogCases) {
        const fresh = await observe("snapshot");
        const dialogRef = fresh.payload.result?.snapshot.split("\n")
          .find(line => line.includes(`button "Show fixture ${label}"`))?.match(/@e\d+/)?.[0];
        assert.ok(dialogRef, JSON.stringify(fresh.payload));
        await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].focus());
        await page.waitForFunction(() => document.hasFocus());
        const [clicked, concurrent] = await page.evaluate(({ workspaceId, browserId, serverId, ref }) => {
          const send = requestId => window.paseoDesktop.browser.executeAutomationCommand({
            type: "browser.automation.execute.request", requestId, workspaceId,
            command: { command: "click", args: { browserId, ref } },
          }, { serverId, uploadRoot: null });
          return Promise.all([send("dialog"), send("concurrent")]);
        }, { workspaceId: target.id, browserId, serverId, ref: dialogRef });
        assert.equal(concurrent.error?.code, "browser_denied", JSON.stringify(concurrent));
        assert.equal(clicked.ok, true, JSON.stringify(clicked));
        if (label === "beforeunload") {
          assert.equal(clicked.dialogs, undefined);
          const departure = await observe("wait", { url: "/left-fixture", timeoutMs: 2000 });
          assert.equal(departure.payload.result?.matched, "url", JSON.stringify(departure.payload));
          for (let attempt = 0; !unloadRequested && attempt < 30; attempt++) await delay(50);
          assert.ok(unloadRequested, "Activated guest ran its beforeunload handler");
        } else {
          const observed = clicked.dialogs?.map(({ type, message, action }) => ({ type, message, action }));
          assert.deepEqual(observed, action ? [{ type: label, message, action }] : undefined);
          assert.equal((await observe("wait", { text, timeoutMs: 1000 })).payload.result?.matched, "text");
        }
      }
      console.log("PASS: native guest alerts are accepted and confirms dismissed; concurrent scoped clicks are refused");
      console.log("PASS: scoped prompt is dismissed; Electron 44 guest still navigates after beforeunload without opening a dialog");

    } else {
      assert.equal((await observe("click", { ref })).payload.code, "browser_no_host");
    }
    assert.equal((await observe("snapshot", {}, other.id)).payload.code, "browser_tab_not_found");
    assert.equal((await observe("wait", { text: "Local page", url: "/fixture" })).payload.code, "invalid_request");
    const crossHost = await page.evaluate(({ workspaceId, browserId, serverId }) =>
      window.paseoDesktop.browser.executeAutomationCommand({
        type: "browser.automation.execute.request", requestId: "foreign", workspaceId,
        command: { command: "screenshot", args: { browserId } },
      }, { serverId: serverId + "-foreign", uploadRoot: null }),
    { workspaceId: target.id, browserId, serverId });
    assert.equal(crossHost.error.code, "browser_denied");
    await address.fill(localUrl.replace(/\/fixture$/, "/noise"));
    await address.press("Enter");
    const ready = await observe("wait", { text: "Noise frame is ready", timeoutMs: 2500 });
    assert.equal(ready.payload.result?.matched, "text");
    assert.equal((await observe("screenshot")).payload.code, "screenshot_no_frame");
    const reached = await page.evaluate(({ workspaceId, browserId, serverId }) => {
      const send = (requestId, args) => window.paseoDesktop.browser.executeAutomationCommand({
        type: "browser.automation.execute.request", requestId, workspaceId,
        command: { command: "wait", args: { browserId, ...args } },
      }, { serverId, uploadRoot: null });
      window.pendingBrowserFixtureWait = send("pending-wait", { text: "Never reached", timeoutMs: 5000 });
      return send("wait-admitted", { url: "/noise", timeoutMs: 1000 });
    }, { workspaceId: target.id, browserId, serverId });
    assert.equal(reached.result?.matched, "url", JSON.stringify(reached));
    await workspaceRow("Garden").click();
    await address.waitFor({ state: "hidden" });
    const canceled = await page.evaluate(() => window.pendingBrowserFixtureWait);
    assert.equal(canceled.error?.code, "browser_tab_not_found", JSON.stringify(canceled));
    assert.match(canceled.error.message, /selection changed/i);
    if (mode === "--click") assert.equal((await observe("click", { ref })).payload.code, "browser_tab_not_found");
    assert.equal((await observe("snapshot")).payload.code, "browser_tab_not_found");
    assert.equal((await observe("screenshot")).payload.code, "browser_tab_not_found");
    await targetRow.click();
    await address.waitFor({ state: "visible" });
    let recovered;
    for (let attempt = 0; attempt < 40; attempt++) {
      recovered = await observe("wait", { text: "Noise frame is ready", timeoutMs: 1000 });
      if (recovered.payload.code !== "browser_tab_not_found") break;
      await delay(100);
    }
    if (!recovered.payload.result) await inspectRenderer();
    assert.equal(recovered.payload.result?.matched, "text", JSON.stringify(recovered.payload));
    console.log("PASS: changing workspace cancels an admitted wait; returning to the workspace restores its active browser automatically");

    const nextWindow = app.waitForEvent("window", { predicate: window => window !== page });
    await app.evaluate(({ Menu }) => Menu.getApplicationMenu().getMenuItemById("new-window").click());
    const sibling = await nextWindow;
    await sibling.waitForFunction(() => typeof window.paseoDesktop?.browser?.executeAutomationCommand === "function");
    const registration = await page.evaluate(({ browserId, serverId, workspaceId }) => {
      const guest = document.querySelector("webview[data-registered-partition]");
      return {
        browserId, serverId, workspaceId,
        partition: guest.getAttribute("partition"), webContentsId: guest.getWebContentsId(),
      };
    }, { browserId, serverId, workspaceId: target.id });
    await assert.rejects(sibling.evaluate(input => window.paseoDesktop.browser.registerAttachedBrowser(input), registration));
    await sibling.evaluate(id => window.paseoDesktop.browser.unregisterWorkspaceBrowser(id), browserId);
    assert.equal((await inventory(target.id))[0]?.browserId, browserId);
    const foreignInventory = await sibling.evaluate(({ serverId, workspaceId }) =>
      window.paseoDesktop.browser.executeAutomationCommand({
        type: "browser.automation.execute.request", requestId: "sibling-inventory", workspaceId,
        command: { command: "list_tabs" },
      }, { serverId, uploadRoot: null }), { serverId, workspaceId: target.id });
    assert.equal(foreignInventory.ok, true, JSON.stringify(foreignInventory));
    assert.deepEqual(foreignInventory.result.tabs, []);
    await sibling.close();
    console.log("PASS: a sibling desktop window cannot inspect, register or unregister another window's local guest");

    const detached = await page.evaluate(async input => {
      const desktop = window.paseoDesktop.browser;
      await desktop.unregisterWorkspaceBrowser(input.browserId);
      await desktop.registerAttachedBrowser(input);
      return desktop.executeAutomationCommand({
        type: "browser.automation.execute.request", requestId: "unregistered-snapshot", workspaceId: input.workspaceId,
        command: { command: "snapshot", args: { browserId: input.browserId } },
      }, { serverId: input.serverId, uploadRoot: null });
    }, registration);
    assert.equal(detached.error?.code, "browser_tab_not_found", JSON.stringify(detached));
    assert.equal((await inventory(target.id))[0]?.isActive, false);
    await page.evaluate(input => window.paseoDesktop.browser.setWorkspaceActiveBrowser(input), registration);
    assert.equal((await observe("snapshot")).type, "browser.automation.response");
    console.log("PASS: explicit unregister drops selection; registering the guest again does not restore it");

    // Hold a real snapshot reply across a same-URL reload in the disposable guest.
    await app.evaluate(({ webContents }, id) => {
      const guest = webContents.fromId(id);
      const original = guest.executeJavaScriptInIsolatedWorld;
      guest.executeJavaScriptInIsolatedWorld = async function (...args) {
        guest.executeJavaScriptInIsolatedWorld = original;
        const result = await original.apply(this, args);
        globalThis.heldBrowserSnapshot = new Promise(resolve => { globalThis.releaseBrowserSnapshot = resolve; });
        await globalThis.heldBrowserSnapshot;
        return result;
      };
    }, registration.webContentsId);
    const pendingSnapshot = observe("snapshot");
    await app.evaluate(async () => {
      for (let attempt = 0; !globalThis.releaseBrowserSnapshot && attempt < 200; attempt++) {
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      if (!globalThis.releaseBrowserSnapshot) throw new Error("No snapshot reply was held");
    });
    const concurrentSnapshot = await page.evaluate(input =>
      window.paseoDesktop.browser.executeAutomationCommand({
        type: "browser.automation.execute.request", requestId: "concurrent-snapshot",
        workspaceId: input.workspaceId, command: { command: "snapshot", args: { browserId: input.browserId } },
      }, { serverId: input.serverId, uploadRoot: null }), registration);
    await app.evaluate(async ({ webContents }, id) => {
      const guest = webContents.fromId(id);
      await guest.loadURL(guest.getURL());
      globalThis.releaseBrowserSnapshot();
      delete globalThis.releaseBrowserSnapshot;
      delete globalThis.heldBrowserSnapshot;
    }, registration.webContentsId);
    assert.equal((await pendingSnapshot).payload.code, "browser_tab_not_found");
    assert.equal(concurrentSnapshot.error?.code, "browser_denied", JSON.stringify(concurrentSnapshot));
    assert.equal((await observe("snapshot")).type, "browser.automation.response");
    console.log("PASS: a reload cancels the old snapshot and fresh observation still works");

    const admitted = await page.evaluate(input => {
      const desktop = window.paseoDesktop.browser;
      const wait = (requestId, args) => desktop.executeAutomationCommand({
        type: "browser.automation.execute.request", requestId, workspaceId: input.workspaceId,
        command: { command: "wait", args: { browserId: input.browserId, ...args } },
      }, { serverId: input.serverId, uploadRoot: null });
      window.pendingBrowserFixtureWait = wait("destroy-wait", { text: "Never reached", timeoutMs: 5000 });
      return wait("destroy-admitted", { url: "/noise", timeoutMs: 1000 });
    }, registration);
    assert.equal(admitted.result?.matched, "url", JSON.stringify(admitted));
    await page.evaluate(id => {
      const guest = Array.from(document.querySelectorAll("webview")).find(view => view.getWebContentsId() === id);
      if (!guest) throw new Error("Missing disposable guest");
      guest.remove();
    }, registration.webContentsId);
    const afterDestroy = await page.evaluate(() => window.pendingBrowserFixtureWait);
    assert.equal(afterDestroy.error?.code, "browser_tab_not_found", JSON.stringify(afterDestroy));
    assert.deepEqual(await inventory(target.id), []);
    console.log("PASS: guest teardown cancels an admitted wait and removes the guest from inventory");
    console.log("PASS: other workspaces, other hosts, hidden tabs, oversized frames, full-page capture and arbitrary script requests are refused");
  }
} finally {
  socket?.close();
  if (app) await app.close();
  try { cli("daemon", "stop"); } catch {}
  guest.close();
  rmSync(profile, { recursive: true, force: true });
}
