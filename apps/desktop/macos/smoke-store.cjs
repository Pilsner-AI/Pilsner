// Launch the packaged client on a disposable Mac runner. No Apple credentials.
const assert = require("node:assert/strict");
const { spawn, execFileSync } = require("node:child_process");
const { once } = require("node:events");
const { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } = require("node:fs");
const { randomUUID } = require("node:crypto");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const { createInterface } = require("node:readline");
const { chromium } = require("../../workspace/node_modules/playwright");
const { verifyStoreResources } = require("./verify-store-bundle.cjs");
const { startLoopbackTls } = require("./smoke-store-tls.cjs");

async function run(bundle, evidence, cliPath) {
  if (process.platform !== "darwin" || !bundle || !evidence || process.env.CI !== "true") {
    throw new Error("Use on a clean macOS CI runner: smoke-store.cjs Pilsner.app EVIDENCE_DIR [PILSNER_CLI]");
  }
  const contents = resolve(bundle, "Contents");
  const resources = join(contents, "Resources");
  verifyStoreResources(resources);
  execFileSync("codesign", ["--verify", "--deep", "--strict", resolve(bundle)], {
    stdio: "inherit", timeout: 300000,
  });
  const plist = key => execFileSync("/usr/libexec/PlistBuddy",
    ["-c", "Print :" + key, join(contents, "Info.plist")], { encoding: "utf8" }).trim();
  assert.equal(plist("CFBundleIdentifier"), "app.pilsner.mobile");
  assert.equal(plist("CFBundleDisplayName"), "Pilsner");
  assert.equal(plist("CFBundleIconName"), "Icon");
  assert(statSync(join(resources, "Assets.car")).size > 0);
  assert(statSync(join(resources, plist("CFBundleIconFile"))).size > 0);
  mkdirSync(evidence, { recursive: true });
  // macOS /var is a symlink and the default per-user path can exceed socket limits.
  const root = mkdtempSync("/private/tmp/pilsner-mas-");
  const home = join(root, "host");
  const profile = join(root, "profile");
  const cli = (...args) => JSON.parse(execFileSync(resolve(cliPath), ["--home", home, "--json", ...args], {
    encoding: "utf8", timeout: 45000, cwd: root, env: {
      PATH: "/usr/bin:/bin", HOME: home, TMPDIR: root, LANG: "en_US.UTF-8", TOKIO_WORKER_THREADS: "2",
    },
  }));
  let started = false;
  let tls;
  try {
    mkdirSync(profile, { mode: 0o700 });
    if (!cliPath) return await launch(contents, evidence, profile);
    const password = randomUUID();
    const passwordFile = join(home, "password");
    mkdirSync(home, { mode: 0o700 });
    writeFileSync(passwordFile, password, { mode: 0o600 });
    writeFileSync(join(home, "config.json"), JSON.stringify({
      listen: "127.0.0.1:0", relayEnabled: false, passwordFile,
      providers: Object.fromEntries(["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .map(id => [id, { disabled: true, probe: false }])),
    }), { mode: 0o600 });
    cli("daemon", "start");
    started = true;
    const { listen, serverId } = JSON.parse(readFileSync(join(home, "runtime/endpoint.json"), "utf8"));
    assert.match(listen, /^127\.0\.0\.1:[1-9]\d*$/);
    assert.ok(serverId);
    tls = await startLoopbackTls(root, listen);
    for (const name of ["Citrus", "Pomelo"]) {
      const dir = join(root, name);
      mkdirSync(dir);
      const workspace = cli("workspace", "create", dir, "--name", name);
      assert.ok(workspace.id);
      await launch(contents, evidence, profile, {
        name, id: workspace.id, serverId, tls, password: name === "Citrus" ? password : undefined,
      });
    }
    console.log("PASS: Store client authenticated over TLS, relaunched and opened a workspace created while closed");
  } finally {
    try {
      if (started) cli("daemon", "stop");
    } finally {
      try {
        if (tls) await tls.close();
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    }
  }
}

async function launch(contents, evidence, profile, fixture) {
  const app = spawn(join(contents, "MacOS", "Pilsner"), [
    "--remote-debugging-address=127.0.0.1", "--remote-debugging-port=0", "--lang=en-US",
    // Trust only the ephemeral fixture key, and only in this smoke process.
    ...(fixture ? [
      "--user-data-dir=" + join(profile, "chromium"),
      "--ignore-certificate-errors-spki-list=" + fixture.tls.pin,
    ] : []),
  ], {
    stdio: ["ignore", "inherit", "pipe"],
    env: { HOME: profile, CFFIXED_USER_HOME: profile, TMPDIR: tmpdir(), PATH: "/usr/bin:/bin", LANG: "en_US.UTF-8" },
  });
  const done = once(app, "exit");
  let browser;
  const timer = setTimeout(() => app.kill("SIGKILL"), 90000);
  try {
    const lines = createInterface({ input: app.stderr });
    const endpoint = await new Promise((resolve, reject) => {
      lines.on("line", line => {
        const match = line.match(/^DevTools listening on (ws:\/\/127\.0\.0\.1:\d+\/devtools\/browser\/\S+)$/);
        if (match) resolve(match[1]);
        else console.error(line);
      });
      done.then(([status]) => reject(new Error("App exited before opening a window: " + status)), reject);
    });
    browser = await chromium.connectOverCDP(endpoint, { timeout: 20000 });
    const [context] = browser.contexts();
    const page = context.pages()[0] || await context.waitForEvent("page");
    page.on("pageerror", error => console.error(error.message));
    page.on("console", entry => { if (entry.type() === "error") console.error(entry.text()); });
    page.setDefaultTimeout(25000);
    await page.waitForURL(/^pilsner-app:\/\/workspace\//);
    assert(statSync(join(profile, "Library/Application Support/Pilsner Mac")).isDirectory());
    if (!fixture || fixture.password) {
      const welcome = page.getByText("Welcome to Pilsner\u2122", { exact: true }).first();
      await welcome.waitFor();
      assert.equal(await welcome.getAttribute("aria-label"), "Welcome to Pilsner");
      await page.getByText("Direct connection", { exact: true }).first().click();
      await page.getByRole("textbox").first().waitFor();
      await page.screenshot({ path: join(evidence, "connection.png") });
    }
    if (fixture) {
      const { id, name, serverId, tls, password } = fixture;
      if (password) {
        await page.locator('input[type="url"]').fill("127.0.0.1");
        await page.getByPlaceholder("7878").fill(String(tls.port));
        const secure = page.getByRole("checkbox", { name: "Encrypt with TLS" });
        if (await secure.getAttribute("aria-checked") !== "true") await secure.click();
        assert.equal(await secure.getAttribute("aria-checked"), "true");
        await page.locator('input[type="password"]').first().fill(password);
        await page.getByText("Connect", { exact: true }).last().click();
      }
      const row = page.getByTestId("sidebar-workspace-row-" + serverId + ":" + id)
        .filter({ visible: true, hasText: name });
      await row.first().click();
      const route = "/h/" + encodeURIComponent(serverId) + "/workspace/" + encodeURIComponent(id);
      await page.waitForURL(url => url.protocol === "pilsner-app:" && url.hostname === "workspace" &&
        url.pathname === route);
      await page.getByTestId("workspace-new-tab-button").filter({ visible: true }).first().waitFor();
      await page.screenshot({ path: join(evidence, name + ".png") });
      console.log("PASS: opened " + name + " on the expected host");
    }
    const exposure = await page.evaluate(() => {
      const forbidden = ["require", "module", "exports", "Buffer", "ipcRenderer",
        "electron", "pilsnerDesktop", "pilsnerLocalHost"];
      const found = forbidden.filter(name => typeof window[name] !== "undefined");
      // Metro may define a plain process.env shim for the web bundle.
      const shim = window.process;
      if (shim !== undefined) {
        const plain = value => value !== null && typeof value === "object" &&
          [null, Object.prototype].includes(Object.getPrototypeOf(value));
        if (!plain(shim) || Reflect.ownKeys(shim).some(key => key !== "env") ||
            !plain(shim.env) || Reflect.ownKeys(shim.env).some(key => key !== "NODE_ENV") ||
            (shim.env.NODE_ENV !== undefined && shim.env.NODE_ENV !== "production")) {
          found.push("process");
        }
      }
      return found;
    });
    assert.deepEqual(exposure, [], "Store renderer exposed a privileged global");
    console.log("PASS: signed bundle integrity, app icons and isolated renderer");
  } finally {
    await browser?.close().catch(() => {});
    if (app.exitCode === null) app.kill("SIGTERM");
    await done;
    clearTimeout(timer);
  }
}

run(...process.argv.slice(2)).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
