#!/usr/bin/env python3
"""Exercise public TypeScript terminal handles and the SDK's terminal stream."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from service_journey import stop_owned_worker


PROBE = r"""
import assert from "node:assert/strict";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";
const [, sdk, listen, serverId, cwd, workspaceId] = process.argv;
const sdkUrl = pathToFileURL(sdk);
const { createPaseoClient } = await import(sdkUrl.href);
// The public handle has capture, but no live stream or resize API.
const { DaemonClient } = await import(new URL("./daemon-client.js", sdkUrl).href);
const options = {
  url: "ws://" + listen + "/ws", password: process.env.SDK_FIXTURE_PASSWORD,
  connectTimeoutMs: 3000, reconnect: { enabled: true, baseDelayMs: 50, maxDelayMs: 100 },
};
const WebSocket = globalThis.WebSocket;
const sockets = [];
const releases = [];
globalThis.WebSocket = class extends WebSocket {
  constructor(...args) {
    super(...args);
    sockets.push(this);
  }
  send(data) {
    if (typeof data === "string" && data.includes('"subscription.release.request"')) {
      const { message } = JSON.parse(data);
      if (message?.type === "subscription.release.request") releases.push(message.subscriptionId);
    }
    return super.send(data);
  }
};

async function until(label, read) {
  const end = Date.now() + 8000;
  do {
    const value = await read();
    if (value) return value;
    await pause(30);
  } while (Date.now() < end);
  assert.fail(label);
}
async function captured(terminal, text) {
  return until("terminal capture did not show: " + text, async () => {
    const page = await terminal.capture();
    return page.lines.some(line => line.trimEnd() === text) && page;
  });
}

const client = createPaseoClient(options);
const streamClient = new DaemonClient({ ...options, clientId: "fixture-terminal-stream", clientType: "cli" });
try {
  await client.connect();
  const workspace = client.workspaces.ref(workspaceId);
  const start = { command: "/bin/sh", args: ["-c", "PS1= PS2= exec /bin/sh -i"], name: "SDK shell", size: { rows: 19, cols: 71 } };
  const terminal = await client.terminals.create({ workspaceId, ...start });
  const snapshot = { id: terminal.id, workspaceId, cwd, name: start.name };
  assert.deepEqual(terminal.current(), snapshot);
  const ref = client.terminals.ref(terminal.id);
  assert.equal(ref.current(), null);
  assert.deepEqual(await ref.refresh({ requestId: "fixture-refresh" }), snapshot);
  assert.deepEqual(client.terminals.ref(snapshot).current(), snapshot);
  const listed = await client.terminals.list({
    workspaceId, cwd: cwd + "/does-not-exist", requestId: "fixture-list",
  });
  assert.deepEqual(listed, { entries: [snapshot], requestId: "fixture-list" });

  function send(command) {
    assert.equal(ref.write(command), command.length);
    assert.equal(ref.sendKeys(["Enter"]), 1);
  }
  // Keep the expected full line out of PTY input echo.
  send("stty -echo; printf 'INIT:%s:' \"$$\"; stty size; printf '\\n%s%s\\n' SHELL_ READY");
  await captured(ref, "SHELL_READY");
  const initial = (await ref.capture()).lines.find(line => /^INIT:\d+:19 71$/.test(line));
  assert.ok(initial, "SDK creation size must reach the PTY");

  const literal = "printf '\\n%s:%s\\n' Enter";
  assert.equal(ref.write(literal), literal.length);
  const keys = ["Space", "'word'", "Enter"];
  assert.equal(ref.sendKeys(keys), 8, "counts transmitted UTF-16 code units");
  const first = await captured(ref, "Enter:word");
  assert.equal(ref.write("# \u{1f642}"), 4, "counts literal UTF-16 input");
  ref.sendKeys(["Enter"]);
  const index = first.lines.findIndex(line => line.trimEnd() === "Enter:word");
  const single = await ref.capture({ start: index, end: index, requestId: "fixture-capture" });
  assert.deepEqual(single, {
    terminalId: terminal.id, lines: [first.lines[index]], totalLines: first.totalLines,
    requestId: "fixture-capture",
  });

  const n = sockets.length;
  sockets.at(-1).close();
  await until("SDK did not reconnect on a new socket", () =>
    sockets.length > n && client.getConnectionState().status === "connected");
  assert.deepEqual(await ref.refresh(), snapshot);
  await captured(ref, initial);
  send("printf '%s%s:%s\\n' RECON NECTED \"$$\"");
  await captured(ref, "RECONNECTED:" + initial.split(":")[1]);

  await streamClient.connect();
  assert.equal(streamClient.getLastServerInfoMessage().serverId, serverId);
  let discardedEvents = 0;
  const discarded = streamClient.observeTerminal(ref.id, () => discardedEvents++, { restore: { mode: "live" } });
  assert.equal((await discarded.ready).error, null);
  const released = discarded.subscriptionId;
  await discarded.release();
  assert.ok(releases.includes(released));
  const releasedCount = discardedEvents;

  const chunks = [];
  const events = [];
  let outputAtExit;
  const observed = streamClient.observeTerminal(ref.id, event => {
    if (event.type === "output") chunks.push(Buffer.from(event.data));
  }, { restore: { mode: "live" } });
  observed.subscribe({
    snapshot: () => {},
    update: event => {
      if (event.type === "terminal_stream_exit") {
        events.push(event.payload);
        outputAtExit = Buffer.concat(chunks).toString("utf8");
      }
    },
  });
  assert.equal((await observed.ready).terminalId, ref.id);
  const subscriptionId = observed.subscriptionId;
  // The shell must read its size after resize. Separate SDK sockets have no
  // ordering guarantee; keep both inputs on the streaming connection.
  streamClient.sendTerminalInput(ref.id, { type: "resize", rows: 23, cols: 65 });
  streamClient.sendTerminalInput(ref.id, { type: "input", data: "printf '%s%s:' FINAL _SIZE; stty size\r" });
  await captured(ref, "FINAL_SIZE:23 65");
  send("printf '%s' FARE; printf '%s\\n' WELL; exit 0");
  await until("native exit was not delivered", () => events.length > 0);
  assert.deepEqual(events, [{ terminalId: ref.id, subscriptionId }]);
  assert.equal(outputAtExit, "FINAL_SIZE:23 65\r\nFAREWELL\r\n",
    "all live output must be delivered in order before exit");
  assert.equal(discardedEvents, releasedCount, "release stops delivery to the previous observation");
  await until("exited terminal stayed in inventory", async () => !(await workspace.terminals.list()).entries.length);
  assert.equal(await ref.refresh(), null);

  const cleanup = await workspace.terminals.create(start);
  await cleanup.kill("fixture-kill");
  assert.equal(cleanup.current(), null);
  assert.equal(await cleanup.refresh(), null);
  const absent = await cleanup.capture({ requestId: "fixture-absent" });
  assert.deepEqual(absent, {
    terminalId: cleanup.id, lines: [], totalLines: 0, requestId: "fixture-absent",
  });
  await cleanup.kill("fixture-repeat-kill");
} finally {
  await streamClient.close();
  await client.close();
}
assert.equal(client.getConnectionState().status, "disposed");
await until("closing SDKs leaves an open socket", () => sockets.every(socket => socket.readyState === WebSocket.CLOSED));
"""


def exercise(binary, sdk, root):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    password = "fixture-sdk-terminal-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password + "\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "PATH": os.environ["PATH"], "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
           "SHELL": "/bin/sh", "ENV": os.devnull}
    try:
        with FixtureHost(binary, home, env) as host:
            endpoint = host.start()
            created = subprocess.check_output(
                [binary, "--home", home, "--json", "workspace", "create", checkout],
                env=env, cwd=checkout, stdin=subprocess.DEVNULL, timeout=20,
            )
            run = subprocess.run(
                ["node", "--input-type=module", "-e", PROBE, sdk, endpoint["listen"],
                 endpoint["serverId"], checkout, json.loads(created)["id"]],
                cwd=checkout, env={**env, "SDK_FIXTURE_PASSWORD": password},
                stdin=subprocess.DEVNULL, capture_output=True, timeout=60,
            )
            assert password.encode() not in run.stderr + run.stdout
            assert run.returncode == 0, run.stderr.decode()
    finally:
        stop_owned_worker(home / "runtime/worker.json")
    print("PASS: public SDK terminal handles, reconnect, live stream cleanup, resize, and lossless exit")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("sdk", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-sdk-terminals-") as temp:
        exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True), Path(temp).resolve())
