import assert from "node:assert/strict";
import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

export async function scriptsContract({ rpc, cli, home, cwd, workspaceId, observer }) {
  const { subscriptionId } = await observer.rpc("session.events.set_subscription.request", {
    events: ["script_status_update"],
  });
  const change = (name, lifecycle) => observer.take(({ message }) =>
    message?.type === "script_status_update" &&
    message.payload.workspaceId === workspaceId &&
    message.payload.subscriptionId === subscriptionId &&
    message.payload.scripts.some(row => row.scriptName === name &&
      row.lifecycle === lifecycle && row.terminalId));
  const host = join(home, "config.json");
  const settings = JSON.parse(readFileSync(host, "utf8"));
  const primary = join(cwd, "pilsner.json");
  const ready = join(cwd, "service-ready");
  const args = { workspaceId, scriptName: "web" };
  const list = () => rpc("workspace.script.list.request", { workspaceId });
  const start = () => rpc("workspace.script.start.request", args);
  const config = { scripts: {
    web: { type: "service", command: 'echo "$PILSNER_PORT:$PASEO_PORT:$PILSNER_SERVICE_API_BACKEND_PORT:$HOST" > service-ready && exec sleep 90' },
    "api-backend": { type: "service", command: "exit 1" },
    check: { command: "echo scripted-output" },
  } };
  writeFileSync(join(cwd, "paseo.json"), JSON.stringify({ scripts: { legacy: { command: "exit 1" } } }));
  writeFileSync(primary, JSON.stringify(config));
  const inventory = await list();
  assert.deepEqual(inventory.scripts.map(s => s.scriptName), ["api-backend", "check", "web"]);
  assert.ok(inventory.scripts.every(s => s.lifecycle === "stopped" && !s.command));
  assert.match((await start()).error, /trusted/);
  assert.equal(existsSync(ready), false);
  const native = cli("exec", workspaceId, "script.list");
  assert.equal(native.config.selected, "pilsner.json");
  assert.equal(native.config.conflict, true);
  writeFileSync(host, JSON.stringify({ ...settings, trustedWorkspaces: [workspaceId] }));
  cli("daemon", "reload");
  writeFileSync(primary, "{");
  assert.match((await list()).error, /pilsner.json/);
  assert.match((await start()).error, /pilsner.json/);
  writeFileSync(primary, JSON.stringify(config));
  const running = await start();
  assert.equal(running.error, null);
  assert.equal(running.script.lifecycle, "running");
  assert.ok(running.script.terminalId);
  assert.ok(running.script.port > 0);
  const pushed = await change("web", "running");
  assert.equal(pushed.payload.scripts.find(row => row.scriptName === "web").terminalId,
    running.script.terminalId);
  for (let attempt = 0; attempt < 100 && !existsSync(ready); attempt++) await delay(20);
  const [port, legacy, peer, hostAddress] = readFileSync(ready, "utf8").trim().split(":");
  assert.equal(port, legacy);
  assert.equal(Number(port), running.script.port);
  assert.ok(Number(peer) > 0 && peer !== port);
  assert.equal(hostAddress, "127.0.0.1");
  assert.match((await start()).error, /already running/);
  const result = await rpc("start_workspace_script_request", { workspaceId, scriptName: "check" });
  assert.equal(result.error, null);
  assert.ok(result.terminalId);
  const stopped = await rpc("workspace.script.stop.request", args);
  assert.equal(stopped.error, null);
  let rows;
  for (let attempt = 0; attempt < 100; attempt++) {
    rows = (await list()).scripts;
    if (rows.every(s => s.lifecycle === "stopped")) break;
    await delay(20);
  }
  assert.ok(rows.every(s => s.lifecycle === "stopped"));
  assert.equal(rows.find(s => s.scriptName === "check").exitCode, 0);
  const exit = await change("check", "stopped");
  assert.equal(exit.payload.scripts.find(row => row.scriptName === "check").exitCode, 0);
  await observer.rpc("subscription.release.request", { subscriptionId });
  assert.equal(rows.find(s => s.scriptName === "web").terminalId, running.script.terminalId);
  writeFileSync(host, JSON.stringify(settings));
  cli("daemon", "reload");
  console.log("PASS: configuration precedence, trust, service ports, terminal script exit and stop.");
}
