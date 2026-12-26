import assert from "node:assert/strict";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const [executable] = process.argv.slice(2);
assert.ok(executable && process.platform === "linux");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-editor-targets-"));
const bin = join(root, "bin");
const project = join(root, "A project");
const file = join(project, "file with spaces.ts");
const capture = join(root, "launches.jsonl");
const env = {
  ...process.env, PILSNER_HOME: join(root, "daemon"), PILSNER_DESKTOP_LOCAL: "0",
  XDG_CONFIG_HOME: join(root, "config"), XDG_DATA_HOME: join(root, "data"),
  XDG_CACHE_HOME: join(root, "cache"), PATH: bin + ":/usr/bin:/bin",
  PILSNER_EDITOR_FIXTURE: capture, PASEO_DESKTOP_MANAGED: "1",
};
delete env.PILSNER_DESKTOP_RENDERER;
const goto = {
  cursor: "cursor", trae: "trae", kiro: "kiro", vscode: "code",
  "vscode-insiders": "code-insiders", vscodium: "codium", antigravity: "antigravity-ide",
};
const jetbrains = {
  "android-studio": "studio", "intellij-idea": "idea", aqua: "aqua", clion: "clion",
  datagrip: "datagrip", dataspell: "dataspell", goland: "goland", phpstorm: "phpstorm",
  pycharm: "pycharm", rider: "rider", rubymine: "rubymine", rustrover: "rustrover", webstorm: "webstorm",
};
const expected = [
  "cursor", "trae", "kiro", "vscode", "vscode-insiders", "vscodium", "zed", "antigravity",
  ...Object.keys(jetbrains), "file-manager",
];
const waitFor = async test => {
  for (let i = 0; i < 100; i++) {
    if (test()) return;
    await delay(100);
  }
  assert.fail("The expected editor process did not record a launch");
};
let app;
try {
  mkdirSync(bin);
  mkdirSync(project);
  writeFileSync(file, "export const fixture = true;\n");
  writeFileSync(capture, "");
  writeFileSync(join(bin, "code"), "");
  mkdirSync(join(bin, "cursor"));
  const launcher = `#!/usr/bin/python3
import json, os, sys
with open(os.environ["PILSNER_EDITOR_FIXTURE"], "a") as capture:
    capture.write(json.dumps({
      "command": os.path.basename(sys.argv[0]), "args": sys.argv[1:],
      "desktopManaged": os.getenv("PASEO_DESKTOP_MANAGED"),
      "pilsnerHome": os.getenv("PILSNER_HOME"),
    }) + "\\n")
`;
  // All editor launches are recorded by local fixtures. No installed editor is run.
  for (const command of [...Object.values(goto), ...Object.values(jetbrains), "zed", "xdg-open"]) {
    if (command === "cursor" || command === "code") continue;
    writeFileSync(join(bin, command), launcher, { mode: 0o700 });
  }
  app = await _electron.launch({ executablePath: executable, env, timeout: 45000 });
  const page = await app.firstWindow();
  await page.locator("#root").waitFor();
  const list = () => page.evaluate(workspacePath => window.paseoDesktop.editor.listTargets({ workspacePath }), project);
  const initial = await list();
  assert.ok(!initial.some(target => ["vscode", "cursor"].includes(target.id)));
  rmSync(join(bin, "cursor"), { recursive: true });
  writeFileSync(join(bin, "cursor"), launcher, { mode: 0o700 });
  writeFileSync(join(bin, "code"), launcher);
  chmodSync(join(bin, "code"), 0o700);
  const targets = await list();
  assert.deepEqual(targets.map(target => target.id), expected);
  assert.equal(targets.find(target => target.id === "vscode").icon.kind, "image");
  assert.deepEqual(targets.find(target => target.id === "file-manager").icon,
    { kind: "symbol", name: "folder" });
  console.log("PASS: the packaged registry lists the Linux editor targets in pinned order, with icons and executable checks.");

  const records = () => readFileSync(capture, "utf8").trim().split("\n").filter(Boolean).map(JSON.parse);
  const launch = input => page.evaluate(value => window.paseoDesktop.editor.openTarget(value), input);
  for (const [id, command] of Object.entries({ ...goto, zed: "zed", ...jetbrains })) {
    const before = records().length;
    await launch({ editorId: id, workspacePath: project, filePath: file, line: 12, column: 3 });
    await waitFor(() => records().length === before + 1);
    const args = id in goto ? [...(id === "kiro" ? ["ide"] : []), project, "--goto", file + ":12:3"]
      : id === "zed" ? [project, file + ":12:3"]
      : id === "android-studio" ? [project, "--line", "12", "--column", "3", file]
      : ["--line", "12", "--column", "3", project, file];
    assert.deepEqual(records().at(-1), { command, args, desktopManaged: null, pilsnerHome: null }, id);
  }
  await launch({ editorId: "vscode", workspacePath: project });
  await waitFor(() => records().length === expected.length);
  assert.deepEqual(records().at(-1).args, [project]);
  console.log("PASS: every Linux editor launches the recorded executable with its exact workspace, file, line and column arguments.");

  const count = records().length;
  for (const value of [
    { editorId: "unlisted", workspacePath: project },
    { editorId: "vscode", workspacePath: "relative" },
    { editorId: "vscode", workspacePath: project, filePath: join(project, "absent") },
    { editorId: "vscode", workspacePath: project, filePath: file, line: 0 },
    { editorId: "xcode", workspacePath: project },
  ]) await assert.rejects(launch(value));
  assert.equal(records().length, count);
  await page.evaluate(path => window.paseoDesktop.editor.openDefaultApp({ path }), file);
  await waitFor(() => records().length === count + 1);
  assert.deepEqual(records().at(-1).args, [file]);
  await launch({ editorId: "file-manager", workspacePath: project });
  await waitFor(() => records().length === count + 2);
  assert.deepEqual(records().at(-1).args, [project]);
  console.log("PASS: invalid paths and targets never launch, and file-manager/default-app use the OS open route.");

  const denied = await app.evaluate(async ({ BrowserWindow, app }) => {
    const { join } = process.getBuiltinModule("path");
    const other = new BrowserWindow({
      show: false,
      webPreferences: {
        sandbox: true, contextIsolation: true, nodeIntegration: false,
        preload: join(app.getAppPath(), "preload.cjs"),
        additionalArguments: ["--pilsner-editor-targets"],
      },
    });
    try {
      await other.loadURL("pilsner-app://workspace/");
      return await other.webContents.executeJavaScript(
        'window.paseoDesktop.editor.listTargets().then(() => false, error => error.message.includes("request refused"))',
      );
    } finally {
      other.destroy();
    }
  });
  assert.equal(denied, true);
  console.log("PASS: an unregistered renderer at the bundled origin cannot use the editor bridge.");
} finally {
  if (app) await app.close();
  rmSync(root, { recursive: true, force: true });
}
