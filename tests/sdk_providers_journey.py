#!/usr/bin/env python3
"""Exercise public TypeScript provider discovery against the Rust daemon."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_provider_journey import PRIVATE, PROBE

SCRIPT = r"""
import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const { createPaseoClient, DaemonRpcError } = await import(pathToFileURL(process.argv[1]).href);
const [, , listen, cwd, unregistered] = process.argv;
const sockets = [];
const requests = [];
const NativeWebSocket = globalThis.WebSocket;
globalThis.WebSocket = class extends NativeWebSocket {
  constructor(...args) {
    super(...args);
    sockets.push(this);
  }
  send(data) {
    if (typeof data === "string" && data.startsWith("{")) {
      const { message } = JSON.parse(data);
      if (message?.type) requests.push(message.type);
    }
    return super.send(data);
  }
};

const client = createPaseoClient({
  url: "ws://" + listen + "/ws", password: process.env.SDK_FIXTURE_PASSWORD,
  connectTimeoutMs: 4000, reconnect: { enabled: false },
  logger: { debug() {}, info() {}, warn(_fields, message) { console.warn(message); }, error() {} },
});
const correlated = (reply, id) => assert.equal(reply.requestId, id);
async function until(read, label) {
  const deadline = Date.now() + 5000;
  do {
    const value = read();
    if (value) return value;
    await delay(25);
  } while (Date.now() < deadline);
  assert.fail(label);
}
try {
  await client.connect();
  for (const [kind, request] of [
    ["get_providers_snapshot_request", options => client.providers.snapshot(options)],
    ["refresh_providers_snapshot_request", options => client.providers.refresh(options)],
  ]) {
    const requestId = "fixture-unregistered-" + kind;
    const deadline = new AbortController();
    try {
      await assert.rejects(Promise.race([
        request({ cwd: unregistered, requestId }),
        delay(3000, null, { signal: deadline.signal }).then(() => assert.fail("provider rejection timed out")),
      ]), error => {
        assert.ok(error instanceof DaemonRpcError);
        assert.equal(error.requestType, kind);
        assert.equal(error.requestId, requestId);
        assert.equal(error.code, "provider_catalog_unavailable");
        assert.ok(!error.message.includes(unregistered), "provider rejection disclosed the directory");
        return true;
      });
    } finally {
      deadline.abort();
    }
  }
  const initial = await client.providers.snapshot({ cwd, requestId: "fixture-snapshot" });
  correlated(initial, "fixture-snapshot");
  const ready = await client.providers.waitForReady({ cwd, timeoutMs: 8000 });
  assert.equal(ready.cwd, cwd);
  assert.ok(!ready.entries.some(row => row.status === "loading"));
  const get = (result, id) => result.entries.find(row => row.provider === id);
  assert.equal(get(ready, "codex").status, "ready");
  assert.equal(get(ready, "codex").models.find(row => row.id === "vendor/main").label, "Synthetic Main");
  assert.equal(get(ready, "claude").enabled, false);

  const [models, modes, availability, diagnostic, usage] = await Promise.all([
    client.providers.listModels("codex", { cwd, requestId: "fixture-models" }),
    client.providers.listModes("codex", { cwd, requestId: "fixture-modes" }),
    client.providers.listAvailable({ requestId: "fixture-availability" }),
    client.providers.diagnostic("codex", { requestId: "fixture-diagnostic" }),
    client.providers.listUsage({ requestId: "fixture-usage" }),
  ]);
  for (const [kind, reply] of Object.entries({ models, modes, availability, diagnostic, usage })) {
    correlated(reply, "fixture-" + kind);
  }
  assert.ok(models.models.some(row => row.id === "vendor/main"));
  assert.ok(modes.modes.some(row => row.id === "readonly"));
  assert.equal(availability.providers.find(row => row.provider === "codex").available, true);
  assert.equal(availability.providers.find(row => row.provider === "claude").available, false);
  assert.equal(diagnostic.provider, "codex");
  assert.match(diagnostic.diagnostic, /Installation: Executable found/);
  assert.ok(Array.isArray(usage.providers));

  const updates = [];
  const unsubscribe = client.providers.subscribe(update => updates.push(update));
  try {
    await until(() => requests.includes("session.events.set_subscription.request"), "catalog subscription was not opened");
    const refreshed = await client.providers.refresh({ providers: ["codex"], requestId: "fixture-refresh" });
    correlated(refreshed, "fixture-refresh");
    assert.equal(refreshed.acknowledged, true);
    await until(() => updates.some(update => get(update, "codex")?.status === "ready"),
      "refresh did not reach the public catalog listener");
  } finally {
    unsubscribe();
  }
  const callbackCount = updates.length;
  await client.providers.refresh({ providers: ["codex"] });
  await client.providers.waitForReady({ timeoutMs: 8000 });
  assert.equal(updates.length, callbackCount, "released catalog listeners do not receive updates");

  const controls = await client.providers.listControls({ provider: "codex/vendor/main", cwd });
  assert.ok(controls.controls.some(control => control.key === "plan_mode"));
  assert.ok(controls.controls.some(control => control.key === "service_tier" &&
    control.choices.some(choice => choice.value === "fast")));
  const features = await client.providers.listFeatures({ provider: "codex/vendor/main", cwd });
  assert.ok(features.features.some(feature => feature.id === "plan_mode"));

  const before = await client.agents.list({ scope: "active" });
  for (const toolPolicy of [
    { preapproved: [{ kind: "tool", name: "Bash" }] },
    { preapproved: [], unmatched: "deny", denyMessage: "Synthetic refusal" },
  ]) {
    await assert.rejects(client.agents.create({
      cwd, config: { provider: "codex/vendor/main", toolPolicy },
    }), /Update the host to use this tool policy/);
  }
  const after = await client.agents.list({ scope: "active" });
  assert.deepEqual(after.entries.map(row => row.agent.id), before.entries.map(row => row.agent.id));
} finally {
  await client.close();
}
assert.equal(client.getConnectionState().status, "disposed");
await until(() => sockets.every(socket => socket.readyState === NativeWebSocket.CLOSED),
  "closing the client did not close its socket");
"""


def exercise(binary, sdk, root):
    home, cwd = root / "home", root / "checkout"
    home.mkdir()
    cwd.mkdir()
    unregistered = root / "unregistered"
    unregistered.mkdir()
    password = "fixture-sdk-providers-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password + "\n")
    probe = root / "catalog.py"
    probe.write_text(PROBE)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {
                "command": sys.executable, "probe": True, "args": ["-B", str(probe)],
                "env": {"PROBE_LOG": str(root / "probes.log"), "PRIVATE_ENV": PRIVATE},
                "models": [{"id": "vendor/main", "description": "Synthetic main model"}],
                "modes": [{"id": "readonly", "label": "Read only"}],
                "defaultModeId": "readonly",
            },
        },
    }))
    env = {"HOME": str(root), "PATH": os.environ["PATH"], "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        subprocess.run([binary, "--home", home, "--json", "workspace", "create", cwd],
                       cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                       check=True, timeout=20)
        result = subprocess.run(
            ["node", "--input-type=module", "-e", SCRIPT, sdk, endpoint["listen"], cwd, unregistered],
            cwd=cwd, env={**env, "SDK_FIXTURE_PASSWORD": password},
            stdin=subprocess.DEVNULL, capture_output=True, timeout=75,
        )
        for secret in (password, PRIVATE):
            assert secret.encode() not in result.stdout + result.stderr
        assert result.returncode == 0, result.stderr.decode()
    assert (root / "probes.log").is_file()
    print("PASS: public SDK provider catalog, refresh, release, and unsupported tool policy refusal")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("sdk", type=Path)
    options = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-sdk-providers-") as temp:
        exercise(options.binary.resolve(strict=True), options.sdk.resolve(strict=True), Path(temp))
