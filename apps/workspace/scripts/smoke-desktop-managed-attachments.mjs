import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [executablePath] = process.argv.slice(2);
assert.ok(executablePath, "Pass the packaged Desktop executable.");
const require = createRequire(import.meta.url);
const { _electron } = require(process.env.PILSNER_PLAYWRIGHT_MODULE || "playwright");
const root = mkdtempSync(join(tmpdir(), "pilsner-attachment-ipc-"));
const home = join(root, "host");
const env = {
  ...process.env, PILSNER_HOME: home, PILSNER_DESKTOP_LOCAL: "0",
  XDG_CONFIG_HOME: join(root, "config"), XDG_CACHE_HOME: join(root, "cache"), XDG_DATA_HOME: join(root, "data"),
};
delete env.PILSNER_DESKTOP_RENDERER;
const call = (page, command, args) => page.evaluate(
  ({ command, args }) => window.paseoDesktop.invoke(command, args), { command, args },
);
let electron;
try {
  mkdirSync(home, { mode: 0o700 });
  electron = await _electron.launch({ executablePath, args: ["--ozone-platform=x11"], env, timeout: 45_000 });
  const left = await electron.firstWindow();
  const nextWindow = electron.waitForEvent("window");
  await left.evaluate(() => window.paseoDesktop.window.openNew());
  const right = await nextWindow;
  await right.waitForFunction(() => Boolean(window.paseoDesktop?.invoke));
  const keep = await left.evaluate(() => window.paseoDesktop.invoke("write_attachment_bytes", {
    attachmentId: "keep", bytes: new Uint8Array([33, 44, 55]), extension: ".png",
  }));
  assert.deepEqual(keep, { path: join(home, "desktop-attachments", "keep.png"), byteSize: 3 });
  const gc = (page, referencedIds) => call(page, "garbage_collect_attachment_files", { referencedIds });
  const stray = await call(left, "write_attachment_base64", {
    attachmentId: "stray", base64: "dW51c2Vk", extension: ".txt",
  });
  const taken = await call(right, "copy_attachment_file", {
    attachmentId: "duplicate", sourcePath: keep.path, extension: ".png",
  });
  assert.equal(await call(right, "read_file_base64", { path: taken.path }), "ISw3");
  assert.deepEqual(await call(left, "find_attachment_file", { attachmentId: "keep", extension: ".png" }), keep);
  assert.equal(await gc(left, ["keep"]), 0);
  assert.equal(existsSync(stray.path), true);
  assert.equal(await gc(right, ["duplicate"]), 1);
  assert.equal(existsSync(stray.path), false);
  assert.equal(existsSync(keep.path), true);
  assert.equal(existsSync(taken.path), true);
  console.log("PASS: packaged Electron writes bytes and Base64, copies, finds and reads attachments; global collection waits for both windows");

  const outside = join(root, "outside.txt");
  const linked = join(home, "desktop-attachments", "linked.txt");
  writeFileSync(outside, "disposable marker");
  symlinkSync(outside, linked);
  await assert.rejects(call(left, "read_file_base64", { path: outside }), /managed storage/);
  await assert.rejects(call(left, "read_file_base64", { path: linked }), /Invalid managed attachment file/);
  await assert.rejects(call(left, "copy_attachment_file", {
    sourcePath: outside, extension: ".txt", attachmentId: "forbidden",
  }), /managed storage/);
  await assert.rejects(gc(left, ["../outside"]), /Invalid attachment references/);
  await call(left, "write_attachment_base64", { attachmentId: "linked", extension: ".txt", base64: "c2FmZQ==" });
  assert.equal(readFileSync(outside, "utf8"), "disposable marker");
  assert.equal(await call(left, "read_file_base64", { path: linked }), "c2FmZQ==");
  assert.equal(await call(left, "delete_attachment_file", { path: linked }), true);
  assert.equal(existsSync(linked), false);
  console.log("PASS: unsafe paths and references are refused, and writing or deleting a managed name leaves the outside file intact");
} finally {
  if (electron) await electron.close();
  rmSync(root, { recursive: true, force: true });
}
