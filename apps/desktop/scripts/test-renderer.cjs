const assert = require("node:assert/strict");
const { mkdtemp, mkdir, rm, symlink, writeFile } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const test = require("node:test");
const { desktopRoute, assets, local, matchesRenderer } = require("../renderer.cjs");

test("only one complete pair of desktop arguments becomes an agent route", () => {
  const target = ["--open-server=srv_demo", "--open-agent=agent.1"];
  assert.equal(desktopRoute(target), "/h/srv_demo/agent/agent.1");
  assert.equal(desktopRoute([target[0], "--open-workspace=ws_2"]), "/h/srv_demo/workspace/ws_2");
  assert.equal(desktopRoute([...target, "--open-workspace=ws_2"]), null);
  assert.equal(desktopRoute(target.slice(0, 1)), null);
  assert.equal(desktopRoute([...target, target[0]]), null);
  for (const value of ["", "../agent", "#other", "a/b", "a?b", "a%23", "a".repeat(129)]) {
    assert.equal(desktopRoute([target[0], "--open-agent=" + value]), null);
  }
});

test("desktop assets and IPC share an exact origin and remain inside the export", async t => {
  const dir = await mkdtemp(join(tmpdir(), "pilsner-assets-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const root = join(dir, "dist");
  await mkdir(root);
  await writeFile(join(root, "index.html"), "application");
  await writeFile(join(root, "engine.wasm"), "module");
  await writeFile(join(dir, "outside.js"), "outside");
  const serve = await assets(root);
  const get = (path, method = "GET") => serve(new Request(new URL(path, local), { method }));
  assert.equal(await (await get("/h/srv/agent/agent.1")).text(), "application");
  const wasm = await get("/engine.wasm");
  assert.equal(wasm.headers.get("content-type"), "application/wasm");
  assert.equal(await wasm.text(), "module");
  assert.equal((await get("/", "HEAD")).body, null);
  assert.equal((await get("/", "POST")).status, 405);
  for (const url of ["pilsner-app://other/", "file:///workspace", "http://workspace/", "data:,demo"]) {
    assert.equal(matchesRenderer(url, local), false);
    assert.equal((await get(url)).status, 404);
  }
  for (const path of ["/missing.js", "/..%2Foutside.js", "/%00", "/%ff"]) {
    assert.equal((await get(path)).status, 404);
  }
  if (process.platform !== "win32") {
    await symlink(join(dir, "outside.js"), join(root, "linked.js"));
    assert.equal((await get("/linked.js")).status, 404);
  }
});
