const assert = require("node:assert/strict");
const { once } = require("node:events");
const { generateKeyPairSync } = require("node:crypto");
const fs = require("node:fs/promises");
const { constants } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { app, BrowserWindow, clipboard, ipcMain, Menu, session } = require("electron");
const source = process.env.PILSNER_TEST_DESKTOP_SOURCE;
const { installMenu } = require(join(source, "menu.cjs"));
const { createDesktopLauncher, openSetupWindow } = require(join(source, "enterprise-setup.cjs"));

async function main() {
  const directory = await fs.mkdtemp(join(tmpdir(), "pilsner-enterprise-electron-"));
  const bundle = join(directory, "enterprise");
  const profile = join(directory, "profile");
  const state = join(profile, "enterprise");
  const executable = join(directory, "bin", process.platform === "win32" ? "pilsner-enterprise.exe" : "pilsner-enterprise");
  const keyFile = join(state, "machine.key");
  await fs.mkdir(bundle, { mode: 0o700 });
  await fs.mkdir(join(directory, "bin"), { mode: 0o700 });
  await fs.mkdir(profile, { mode: 0o700 });
  app.setPath("userData", profile);
  await fs.copyFile(process.env.PILSNER_TEST_ENTERPRISE_BINARY, executable, constants.COPYFILE_FICLONE);
  await fs.chmod(executable, 0o700);
  const key = generateKeyPairSync("ed25519").publicKey.export({ type: "spki", format: "der" })
    .subarray(-32).toString("hex");
  const trust = { license_keys: { fixture: key }, policy_keys: { fixture: key } };
  await fs.writeFile(join(bundle, "trust.json"), JSON.stringify(trust));
  const manifest = { version: 1, organization: "fixture-org", machine: "fixture-machine",
    managementOrigin: "https://management.example.invalid", trust };
  await fs.writeFile(join(bundle, "deployment.json"), JSON.stringify({
    organization: manifest.organization, machine: manifest.machine, local_subject: "fixture-user",
  }));
  const incoming = join(directory, "received.json");
  await fs.writeFile(incoming, JSON.stringify(manifest));

  app.on("window-all-closed", () => {});
  await app.whenReady();
  // Keep the workspace shell open while the separate setup window comes and goes.
  const workspace = new BrowserWindow({
    show: false, frame: false, autoHideMenuBar: true, webPreferences: { sandbox: true },
  });
  const warnings = [];
  const pages = [];
  let selected;
  let imports = 0;
  const launcher = createDesktopLauncher({
    resources: directory, profile, packaged: true, bundledRenderer: true, focusedWindow: () => workspace,
    dialog: {
      async showOpenDialog(parent) {
        assert.equal(parent, workspace);
        imports++;
        return { canceled: false, filePaths: [incoming] };
      },
      async showMessageBox(parent, options) {
        assert.equal(parent, workspace);
        if (options.type === "warning") warnings.push(options.detail);
        else {
          assert.match(options.message, /fixture-org/);
          assert.match(options.detail, /fixture-machine/);
          assert.match(options.detail, /https:\/\/management.example.invalid/);
        }
        return { response: 0 };
      },
    },
    openPage: async url => {
      const page = await openSetupWindow({ BrowserWindow, session }, url);
      pages.push({ page, url });
      return page;
    },
  });
  try {
    installMenu(ipcMain, { openWindow: () => {}, openEnterpriseSetup: () => { selected = launcher.open(); },
      activeBrowser: () => null, trustedFrame: () => false });
    const item = () => Menu.getApplicationMenu().getMenuItemById("enterprise-setup");
    const click = () => item().click();
    assert.equal(item().accelerator, "CmdOrCtrl+Alt+E");
    await workspace.loadURL("about:blank");
    workspace.show();
    workspace.focus();
    for (const type of ["keyDown", "keyUp"]) {
      const modifiers = [process.platform === "darwin" ? "meta" : "control", "alt"];
      workspace.webContents.sendInputEvent({ type, keyCode: "E", modifiers });
    }
    for (let attempt = 0; attempt < 40 && !selected; attempt++) {
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    assert.ok(selected, "the setup accelerator must work with a hidden menu bar");
    click();
    await selected;
    assert.deepEqual(warnings, []);
    assert.equal(pages.length, 1);
    assert.equal(imports, 1);
    await fs.unlink(incoming);
    const [{ page, url }] = pages;
    const extract = body => page.webContents.executeJavaScript(body);
    for (let attempt = 0; attempt < 80; attempt++) {
      if (await extract('!document.getElementById("activate-button").disabled')) break;
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    assert.equal(await extract('document.getElementById("activate-button").disabled'), false);
    assert.match(await extract('document.querySelector("#setup-target").textContent'), /fixture-org \/ fixture-machine/);
    assert.equal(await extract('typeof require'), "undefined");
    assert.equal(await extract('window.open("http://127.0.0.1:1/") === null'), true);
    await extract('location.href = "http://127.0.0.1:1/"; void 0;');
    assert.equal(page.webContents.getURL(), url);
    clipboard.writeText("invalid synthetic invitation");
    await extract('document.querySelector("#invitation").focus(); void 0;');
    page.webContents.paste();
    assert.equal(await extract('document.querySelector("#invitation").value'), "invalid synthetic invitation");
    clipboard.clear();
    await extract('document.querySelector("#activate-button").click(); void 0;');
    for (let attempt = 0; attempt < 80; attempt++) {
      if ((await extract('document.querySelector("#setup-status").textContent')).includes("malformed")) break;
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    assert.match(await extract('document.querySelector("#setup-status").textContent'), /malformed/);
    await assert.rejects(fs.access(keyFile));
    click();
    assert.equal(pages.length, 1);
    const firstClosed = once(page, "closed");
    page.close();
    await firstClosed;
    click();
    await selected;
    assert.equal(pages.length, 2);
    assert.equal(imports, 1);
    await launcher.close();
    assert.equal(pages[1].page.isDestroyed(), true);
    await assert.rejects(fetch(pages[1].url, { signal: AbortSignal.timeout(3000) }));
    console.log("PASS Electron Enterprise Setup menu, configuration import, Rust setup assets, fixed navigation, refusal, reopen and cleanup");
  } finally {
    await launcher.close();
    workspace.destroy();
    await fs.rm(directory, { recursive: true, force: true });
  }
}
main().then(() => app.exit(0), error => {
  console.error(error.message);
  app.exit(1);
});
