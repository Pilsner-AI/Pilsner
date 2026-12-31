const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs/promises");
const { generateKeyPairSync, sign } = require("node:crypto");
const { execFile } = require("node:child_process");
const { promisify } = require("node:util");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { test } = require("node:test");
const { adminConfigDirectory, allowRequest, createDesktopLauncher, createLauncher, desktopProvisioning,
  loadProvisioning, prepareManagedDesktop, startSetup } =
  require("../enterprise-setup.cjs");
const { startDesktopBridge } = require("../stdio-bridge.cjs");

const rustBinary = process.env.PILSNER_TEST_ENTERPRISE_BINARY;
const cliBinary = process.env.PILSNER_TEST_DESKTOP_CLI;
const managedBinary = process.env.PILSNER_TEST_MANAGED_HOST;

async function provision(t) {
  const resources = await fs.mkdtemp(join(tmpdir(), "pilsner-enterprise-desktop-"));
  t.after(() => fs.rm(resources, { recursive: true, force: true }));
  const root = join(resources, "enterprise");
  await fs.mkdir(root, { mode: 0o700 });
  await fs.mkdir(join(resources, "bin"), { mode: 0o700 });
  const state = join(root, "private state");
  const binary = join(root, process.platform === "win32" ? "pilsner-enterprise.exe" : "pilsner-enterprise");
  const packagedBinary = join(resources, "bin", process.platform === "win32" ? "pilsner-enterprise.exe" : "pilsner-enterprise");
  const config = join(root, "setup.json");
  const trust = join(root, "trust.json");
  await fs.mkdir(state, { mode: 0o700 });
  const manifest = {
    version: 1, organization: "fixture-org", machine: "fixture:machine@01",
    managementOrigin: "http://127.0.0.1:41234", database: join(state, "policy.sqlite"),
    keyFile: join(state, "machine.key"),
  };
  const write = (data = manifest) => fs.writeFile(config, JSON.stringify(data), { mode: 0o600 });
  await write();
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const key = publicKey.export({ type: "spki", format: "der" })
    .subarray(-32).toString("hex");
  await fs.writeFile(trust, JSON.stringify({ license_keys: { fixture: key }, policy_keys: { fixture: key } }),
    { mode: 0o600 });
  return { resources, root, state, binary, packagedBinary, config, trust, manifest, write, privateKey };
}

async function portable(t) {
  const fixture = await provision(t);
  const { resources, manifest, trust, config, packagedBinary } = fixture;
  await fs.writeFile(packagedBinary, "", { mode: 0o700 });
  await fs.unlink(config);
  const profile = join(resources, "desktop profile");
  await fs.mkdir(profile, { mode: 0o700 });
  const source = join(resources, "received.json");
  const inputs = { resources, profile, chooseConfiguration: async () => source, confirmConfiguration: async () => true };
  const data = { version: 1, organization: manifest.organization, machine: manifest.machine,
    managementOrigin: "https://management.example", trust: JSON.parse(await fs.readFile(trust, "utf8")) };
  await fs.writeFile(source, JSON.stringify(data));
  return { ...fixture, binary: packagedBinary, inputs, source, data, saved: join(profile, "enterprise", "setup.json") };
}

test("packaged setup works without an override; explicit provisioning takes precedence and fails closed", async t => {
  const bundled = await provision(t);
  const explicit = await provision(t);
  for (const binary of [bundled.packagedBinary, explicit.binary]) await fs.writeFile(binary, "", { mode: 0o700 });
  const { resources } = bundled;
  assert.deepEqual(await desktopProvisioning({ resources }), loadProvisioning(bundled.root, join(resources, "bin")));
  const settings = { resources, override: explicit.root };
  assert.deepEqual(await desktopProvisioning(settings), loadProvisioning(explicit.root));
  await fs.unlink(explicit.binary);
  const split = await desktopProvisioning(settings);
  assert.equal(split.binary, bundled.packagedBinary);
  assert.equal(split.args[3], explicit.trust);
  await fs.unlink(explicit.trust);
  await assert.rejects(desktopProvisioning(settings), /not finished provisioning/);
  await assert.rejects(desktopProvisioning({ resources, override: "relative" }), /not finished provisioning/);
});

test("import requires confirmation, pins local paths, checks trusted keys again after restart", async t => {
  const { inputs, source, saved, data, binary, trust } = await portable(t);
  assert.equal(await desktopProvisioning({ ...inputs, chooseConfiguration: async () => null }), null);
  assert.equal(await desktopProvisioning({ ...inputs, confirmConfiguration: async () => false }), null);
  await assert.rejects(fs.access(join(inputs.profile, "enterprise")));
  const command = await desktopProvisioning(inputs);
  const state = join(inputs.profile, "enterprise");
  assert.equal(command.binary, binary);
  assert.deepEqual(command.args, ["--db", join(state, "host-policy.sqlite"), "--trust-file", trust,
    "setup", data.organization, data.machine, "--management-origin", data.managementOrigin, "--key-file", join(state, "machine.key")]);
  assert.deepEqual(JSON.parse(await fs.readFile(saved, "utf8")), data);
  await fs.unlink(source);
  await fs.writeFile(join(state, "pilsner-enterprise"), "never use this", { mode: 0o700 });
  assert.deepEqual(await desktopProvisioning(inputs), command);
  await fs.writeFile(trust, JSON.stringify({ ...data.trust, max_lease_seconds: 3600 }));
  await assert.rejects(desktopProvisioning(inputs), /does not match/);
  await fs.writeFile(trust, JSON.stringify(data.trust));
  await fs.writeFile(saved, JSON.stringify({ ...data, database: "/some/other/database" }));
  await assert.rejects(desktopProvisioning(inputs), /does not match/);
});

test("a trust change while the import dialog is open leaves the profile unbound", async t => {
  const { inputs, data, trust } = await portable(t);
  const confirmConfiguration = async () => {
    await fs.writeFile(trust, JSON.stringify({ ...data.trust, max_lease_seconds: 3600 }));
    return true;
  };
  await assert.rejects(desktopProvisioning({ ...inputs, confirmConfiguration }), /does not match/);
  assert.deepEqual(await fs.readdir(inputs.profile), []);
});

test("an unmanaged install keeps its original startup; an incomplete deployment never selects that host", async t => {
  const { root, inputs, data } = await portable(t);
  const settings = { resources: inputs.resources, profile: inputs.profile };
  assert.equal(await prepareManagedDesktop(settings), null);
  await fs.writeFile(join(root, "deployment.json"), JSON.stringify({
    organization: data.organization, machine: "wrong-machine", local_subject: "operator",
  }));
  await assert.rejects(prepareManagedDesktop(settings), /managed host is unavailable/);
  await assert.rejects(desktopProvisioning({ ...inputs, requireDeployment: true }), /not finished provisioning/);
  assert.deepEqual(await fs.readdir(inputs.profile), []);
});

test("an import cannot supply an executable, secrets, paths, untrusted verifiers or origin", async t => {
  const { inputs, source, data, binary, trust } = await portable(t);
  const badKey = { fixture: "ab".repeat(32) };
  for (const changes of [
    { binary }, { database: source }, { invitation: "never display" }, { keyFile: trust },
    { machine: "--help" }, { managementOrigin: "http://127.0.0.1:8080" },
    { managementOrigin: "https://management.example/#invitation" },
    { trust: { ...data.trust, license_keys: badKey } }, { trust: { ...data.trust, policy_keys: badKey } },
    { trust: { ...data.trust, max_lease_seconds: 86401 } }, { trust: { ...data.trust, private_key: "not allowed" } },
  ]) {
    await fs.writeFile(source, JSON.stringify({ ...data, ...changes }));
    await assert.rejects(desktopProvisioning(inputs), /does not match/);
  }
  await fs.writeFile(source, " ".repeat(65536) + JSON.stringify(data));
  await assert.rejects(desktopProvisioning(inputs), /does not match/);
  await assert.rejects(fs.access(join(inputs.profile, "enterprise")));
  await fs.writeFile(source, JSON.stringify(data));
  await fs.unlink(trust);
  await assert.rejects(desktopProvisioning(inputs), /not finished provisioning/);
});

test("only the full desktop offers setup; missing components give guidance before a file is requested", async t => {
  const { resources, binary } = await provision(t);
  const warnings = [];
  const settings = {
    resources, bundledRenderer: true, packaged: true, focusedWindow: () => null,
    dialog: { showMessageBox: async options => warnings.push(options) },
    openPage: () => assert.fail("no setup process should start"),
  };
  assert.equal(createDesktopLauncher({ ...settings, mas: true }), null);
  assert.equal(createDesktopLauncher({ ...settings, bundledRenderer: false }), null);
  assert.equal(createDesktopLauncher({ ...settings, packaged: false }), null);
  await assert.rejects(fs.access(binary));
  const launcher = createDesktopLauncher(settings);
  await launcher.open();
  await launcher.close();
  assert.equal(warnings.length, 1);
  assert.match(warnings[0].detail, /trust\.json and deployment\.json/);
  assert.ok(warnings[0].detail.includes(adminConfigDirectory()));
});

test("system deployment locations are independent of the signed application bundle", () => {
  assert.equal(adminConfigDirectory("linux"), "/etc/pilsner/enterprise");
  assert.equal(adminConfigDirectory("darwin"), "/Library/Application Support/Pilsner/enterprise");
  assert.equal(adminConfigDirectory("win32", "D:\\ProgramData"), "D:\\ProgramData\\Pilsner\\enterprise");
});

async function installedManagedFixture(t) {
  const fixture = await portable(t);
  const { inputs, data, root, binary, privateKey, trust } = fixture;
  await fs.copyFile(rustBinary, binary, require("node:fs").constants.COPYFILE_FICLONE);
  await fs.chmod(binary, 0o700);
  const descriptor = join(root, "deployment.json");
  const deployment = { organization: data.organization, machine: data.machine, local_subject: "fixture-user" };
  await fs.writeFile(descriptor, JSON.stringify(deployment));
  const { binding } = await desktopProvisioning(inputs);
  const install = async (kind, payload, ...args) => {
    const body = Buffer.from(JSON.stringify(payload));
    const message = Buffer.concat([Buffer.from("pilsner-enterprise/" + kind + "/v1\0fixture\0"), body]);
    const file = join(root, kind + ".json");
    await fs.writeFile(file, JSON.stringify({ key_id: "fixture", payload: body.toString("base64url"),
      signature: sign(null, message, privateKey).toString("base64url") }));
    await promisify(execFile)(binary, ["--db", binding.database, "--trust-file", trust, ...args, file]);
  };
  const now = Math.floor(Date.now() / 1000);
  const terms = { schema: 1, organization_id: data.organization, license_id: "test-license", revision: 1,
    not_before: now - 60, expires_at: now + 3600, revoked: false, max_machines: 1, machine_ids: [data.machine] };
  const lease = { schema: 1, organization_id: data.organization, machine_id: data.machine,
    license_id: terms.license_id, license_revision: 1, revision: 1, issued_at: now - 30, expires_at: now + 1200,
    rules: [{ subject: deployment.local_subject, action: "workspace_open", resource: "machine/" + data.machine + "/*",
      effect: "allow" }] };
  const installTerms = (doc = terms) => install("license", doc, "install-license", data.organization);
  const installLease = (doc = lease) => install("policy-lease", doc, "install-policy", data.organization, data.machine);
  return { ...fixture, binding, descriptor, deployment, terms, lease, installTerms, installLease };
}

test("managed startup needs a trusted identity plus an active, matching signed license and policy", {
  skip: !rustBinary,
}, async t => {
  const { inputs, binding, descriptor, deployment, terms, installTerms, installLease } = await installedManagedFixture(t);
  const prepare = () => prepareManagedDesktop({ resources: inputs.resources, profile: inputs.profile });
  await assert.rejects(prepare(), /managed host is unavailable/);
  await fs.writeFile(binding.key, "12".repeat(32), { mode: 0o600 });
  await installTerms();
  await assert.rejects(prepare(), /managed host is unavailable/);
  await installLease();
  const result = await prepare();
  assert.equal(result.home, join(inputs.profile, "enterprise-host"));
  const resolved = JSON.parse(await fs.readFile(result.managedDeployment, "utf8"));
  assert.equal(resolved.database, binding.database);
  assert.equal(resolved.local_subject, deployment.local_subject);
  await fs.writeFile(descriptor, JSON.stringify({ ...deployment, local_subject: "another-user" }));
  await assert.rejects(prepare(), /managed host is unavailable/);
  await fs.writeFile(descriptor, JSON.stringify({ ...deployment, machine: "another-machine" }));
  await assert.rejects(prepare(), /managed host is unavailable/);
  await fs.writeFile(descriptor, JSON.stringify(deployment));
  await installTerms({ ...terms, revision: 2, expires_at: terms.not_before + 15 });
  await assert.rejects(prepare(), /managed host is unavailable/);
  await installTerms({ ...terms, revision: 3, revoked: true, machine_ids: [] });
  await assert.rejects(prepare(), /managed host is unavailable/);
  await fs.unlink(descriptor);
  await assert.rejects(prepare(), /managed host is unavailable/);
});

test("the desktop bridge starts only the matching managed host and refuses tickets after revocation", {
  skip: !rustBinary || !cliBinary || !managedBinary,
}, async t => {
  const { inputs, binding, terms, installTerms, installLease } = await installedManagedFixture(t);
  const extension = process.platform === "win32" ? ".exe" : "";
  const binary = join(inputs.resources, "bin", "pilsner" + extension);
  for (const [source, dest] of [[cliBinary, binary],
    [managedBinary, join(inputs.resources, "bin", "pilsner-managed-host" + extension)]]) {
    await fs.copyFile(source, dest, require("node:fs").constants.COPYFILE_FICLONE);
    await fs.chmod(dest, 0o700);
  }
  await fs.writeFile(binding.key, "12".repeat(32), { mode: 0o600 });
  await installTerms();
  await installLease();
  const managed = await prepareManagedDesktop({ resources: inputs.resources, profile: inputs.profile });
  const bridge = await startDesktopBridge({ ...managed, binary, env: { ...process.env, PILSNER_HOME: managed.home } });
  try {
    assert.equal(bridge.started, true);
    assert.match(bridge.listen, /^127\.0\.0\.1:\d+$/);
    assert.match(await bridge.ticket(), /^pdt1_[0-9a-f]{64}$/);
    await installTerms({ ...terms, revision: 2, revoked: true, machine_ids: [] });
    await assert.rejects(bridge.ticket(), /could not issue|closed|exited/);
  } finally { await bridge.close(); }
});

test("manifest fixes executable and verifier, refuses overrides and unsafe paths", {
  skip: process.platform === "win32",
}, async t => {
  const installed = await provision(t);
  const { root, state, binary, trust, manifest, write } = installed;
  await fs.writeFile(binary, "#!" + process.execPath + "\n", { mode: 0o700 });
  const config = loadProvisioning(root);
  assert.equal(config.binary, binary);
  assert.deepEqual(config.args, ["--db", manifest.database, "--trust-file", trust, "setup",
    manifest.organization, manifest.machine, "--management-origin", manifest.managementOrigin, "--key-file", manifest.keyFile]);
  for (const bad of [
    { ...manifest, executable: binary },
    { ...manifest, invitation: "must not pass" },
    { ...manifest, organization: "--help" },
    { ...manifest, keyFile: "relative.key" },
    { ...manifest, managementOrigin: "https://management.invalid/console#invitation" },
    { ...manifest, managementOrigin: "http://management.invalid" },
  ]) {
    await write(bad);
    assert.throws(() => loadProvisioning(root), /not finished provisioning/);
  }
  await write();
  await fs.chmod(state, 0o755);
  assert.throws(() => loadProvisioning(root), /not finished provisioning/);
  await fs.chmod(state, 0o700);
  await fs.rename(binary, binary + ".old");
  await fs.symlink(binary + ".old", binary);
  assert.throws(() => loadProvisioning(root), /not finished provisioning/);
});

test("window network boundary only allows fixed setup page resources on the exact origin", () => {
  const origin = "http://127.0.0.1:5555";
  assert.equal(allowRequest(origin + "/", "GET", "mainFrame", origin), true);
  for (const file of ["/setup", "/setup.js", "/site.css"]) {
    assert.equal(allowRequest(origin + file, "GET", "xhr", origin), true);
    assert.equal(allowRequest(origin + file, "GET", "mainFrame", origin), false);
  }
  assert.equal(allowRequest(origin + "/activate", "POST", "xhr", origin), true);
  for (const url of ["https://example.invalid/", "http://localhost:5555/", "http://127.0.0.1:5556/",
    origin + "/?x=1", origin + "/#x", origin + "/../outside", "file:///tmp/config"]) {
    assert.equal(allowRequest(url, "GET", "mainFrame", origin), false);
  }
  assert.equal(allowRequest(origin + "/activate", "GET", "xhr", origin), false);
});

test("invalid readiness is private, startup times out, and stubborn owned children are reaped", {
  skip: process.platform === "win32",
}, async t => {
  const { root, binary } = await provision(t);
  const write = source => fs.writeFile(binary, "#!" + process.execPath + "\n" + source, { mode: 0o700 });
  const config = { root, binary, args: [] };
  const prefix = "Open http://127.0.0.1:31337 in a browser on this machine. Setup closes in 15 minutes or when you stop it.";
  for (const mode of ["foreign", "overflow", "silent", "stubborn"]) {
    const codes = {
      foreign: 'process.stderr.write("Open http://127.0.0.2:31337 private-noise\\n");',
      overflow: 'process.stderr.write("x".repeat(2048));',
      silent: "",
      stubborn: 'process.on("SIGTERM", () => {});\nprocess.stderr.write(' + JSON.stringify(prefix + "\n") + ");",
    };
    await write(codes[mode] + "\nsetInterval(() => {}, 1000);\n");
    const run = startSetup(config, { readyTimeout: mode === "stubborn" ? 5000 : 200, closeTimeout: 60 });
    if (mode === "stubborn") assert.equal(await run.ready, "http://127.0.0.1:31337/");
    else await assert.rejects(run.ready, error => /could not start/.test(error.message) && !error.message.includes("private-noise"));
    await run.stop();
    await run.closed;
    assert.equal(run.isOpen(), false);
  }
});

class FakeWindow extends EventEmitter {
  constructor(url) { super(); this.url = url; this.focuses = 0; this.minimized = false; this.destroyed = false; }
  isDestroyed() { return this.destroyed; }
  isMinimized() { return this.minimized; }
  restore() { this.minimized = false; }
  focus() { this.focuses++; }
  show() { this.shown = true; }
  destroy() { this.destroyed = true; this.emit("closed"); }
}

test("one menu launch, reopen the same page, close/reap, then start and close on quit", {
  skip: !rustBinary,
}, async t => {
  const { root, binary, manifest } = await provision(t);
  await fs.copyFile(rustBinary, binary, require("node:fs").constants.COPYFILE_FICLONE);
  await fs.chmod(binary, 0o700);
  const warnings = [];
  const visits = [];
  const launcher = createLauncher({
    directory: root,
    openPage: async url => {
      const data = await fetch(new URL("setup", url)).then(response => response.json());
      assert.deepEqual(data, { version: 1, organization_id: manifest.organization,
        machine_id: manifest.machine, management_origin: manifest.managementOrigin });
      const landing = await fetch(url);
      assert.equal(landing.headers.get("cache-control"), "no-store");
      assert.match(await landing.text(), /Activate machine/);
      const rejected = await fetch(new URL("activate", url), {
        method: "POST", headers: { "Content-Type": "application/json", Origin: new URL(url).origin },
        body: JSON.stringify({ invitation: "invalid fixture" }),
      });
      assert.equal(rejected.status, 400);
      assert.equal((await rejected.json()).error, "invalid_invitation");
      const window = new FakeWindow(url);
      visits.push(window);
      return window;
    },
    showFailure: message => warnings.push(message),
  });
  try {
    await Promise.all([launcher.open(), launcher.open()]);
    assert.deepEqual(warnings, []);
    assert.equal(visits.length, 1);
    const first = visits[0];
    first.minimized = true;
    launcher.open();
    assert.equal(first.focuses, 1);
    assert.equal(first.isMinimized(), false);
    first.destroy();
    await launcher.open();
    assert.equal(visits.length, 2);
    // Where a listener is gone, the old URL is closed or the OS deliberately reused it.
    if (first.url !== visits[1].url) await assert.rejects(fetch(first.url, { signal: AbortSignal.timeout(2000) }));
  } finally {
    await launcher.close();
  }
  assert.deepEqual(warnings, []);
  assert.equal(visits[1].isDestroyed(), true);
  await assert.rejects(fetch(visits[1].url, { signal: AbortSignal.timeout(2000) }));
  await assert.rejects(fs.access(manifest.keyFile));
});

test("missing provisioning gives an administrator-directed message and no setup view", async () => {
  const warnings = [];
  const launcher = createLauncher({
    directory: "untrusted-relative", showFailure: message => warnings.push(message),
    openPage: () => assert.fail("a page cannot open without provisioning"),
    start: () => assert.fail("a process cannot start without provisioning"),
  });
  await launcher.open();
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /administrator has not finished provisioning/);
  await launcher.close();
});
