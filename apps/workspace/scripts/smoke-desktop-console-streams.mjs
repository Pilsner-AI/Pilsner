import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [executable] = process.argv.slice(2);
assert.ok(executable, "Pass the packaged Desktop executable");
const { _electron } = createRequire(import.meta.url)("playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-desktop-console-"));
const env = {
  ...process.env, PILSNER_HOME: join(root, "host"), PILSNER_DESKTOP_LOCAL: "0",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"),
  XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
let application;
try {
  application = await _electron.launch({ executablePath: executable, env, timeout: 45000 });
  const page = await application.firstWindow();
  for (const name of ["stdout", "stderr"]) {
    application.process()[name].destroy();
    const code = await application.evaluate((_electron, name) => new Promise((resolve, reject) => {
      const stream = process[name];
      const { errorMonitor } = process.getBuiltinModule("node:events");
      const timer = setTimeout(() => reject(new Error("No pipe error from " + name)), 5000);
      stream.once(errorMonitor, error => {
        clearTimeout(timer);
        resolve(error.code);
      });
      stream.write("pilsner packaged console probe\n");
    }), name);
    assert.equal(code, "EPIPE");
    assert.equal(await page.evaluate(() => window.paseoDesktop.getPendingOpenProject()), null);
    console.log(`PASS: Desktop stays responsive after its launcher closes ${name}.`);
  }
} finally {
  if (application) await application.close();
  rmSync(root, { recursive: true, force: true });
}
