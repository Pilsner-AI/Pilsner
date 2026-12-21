#!/usr/bin/env python3
"""Exercise the public TypeScript configuration API against an isolated Rust daemon."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost

PROBE = r"""
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { pathToFileURL } from "node:url";

const { createPaseoClient, DaemonRpcError } = await import(pathToFileURL(process.argv[1]).href);
const url = "ws://" + process.argv[2] + "/ws";
const options = { url, reconnect: { enabled: false }, connectTimeoutMs: 2500 };
let calls = 0;
const localOwnerCredential = async () => {
  calls++;
  return process.env.SDK_LOCAL_OWNER;
};
for (const invalid of [
  { url: "ws://localhost:8080/ws" }, { url: "ws://127.1:8080/ws" },
  { url: "ws://127.0.0.1:8080/ws?relay=true" }, { url: "ws://127.0.0.1:8080/../ws" },
  { url: "ws://127.0.0.1:8080/ws\n" }, { url: "ws://127.0.0.1:65536/ws" },
  { url: "wss://127.0.0.1:8080/ws" }, { url: "ws://192.0.2.2:8080/ws" },
  { password: "do-not-combine" }, { authHeader: "do-not-combine" },
  { e2ee: { enabled: true } }, { transportFactory: () => assert.fail("custom transport used") },
]) {
  assert.throws(() => createPaseoClient({ ...options, localOwnerCredential, ...invalid }),
    /requires a direct numeric loopback WebSocket/);
}
assert.equal(calls, 0);

// The ordinary WebSocket must not authenticate through an upgrade redirect.
const redirect = createServer();
redirect.on("upgrade", (_request, socket) => {
  socket.end("HTTP/1.1 302 Found\r\nLocation: " + url + "\r\nContent-Length: 0\r\n\r\n");
});
await new Promise(resolve => redirect.listen(0, "127.0.0.1", resolve));
const redirected = createPaseoClient({
  ...options, url: "ws://127.0.0.1:" + redirect.address().port + "/ws", localOwnerCredential,
});
try {
  await assert.rejects(redirected.connect());
  assert.equal(calls, 0);
} finally {
  await redirected.close();
  await new Promise(resolve => redirect.close(resolve));
}

const owner = createPaseoClient({ ...options, localOwnerCredential });
const visitor = createPaseoClient({ ...options, password: process.env.SDK_FIXTURE_PASSWORD });
try {
  assert.equal(calls, 0);
  await owner.connect();
  await visitor.connect();
  assert.equal(calls, 1);
  assert.equal(owner.getConnectionState().status, "connected");
  const before = await owner.config.get("fixture-before");
  assert.equal(before.requestId, "fixture-before");
  assert.equal(before.config.idleRuntimeCleanup, true);
  assert.ok(Object.hasOwn(before.config.providers, "codex"));
  const denied = await visitor.config.get("fixture-visitor");
  assert.equal(denied.requestId, "fixture-visitor");
  assert.deepEqual(denied.config.providers, {});
  await assert.rejects(visitor.config.patch({ idleRuntimeCleanup: false }, "fixture-denied"),
    error => error instanceof DaemonRpcError && error.code === "forbidden");
  const changed = await owner.config.patch({ idleRuntimeCleanup: false }, "fixture-change");
  assert.equal(changed.requestId, "fixture-change");
  assert.equal(changed.config.idleRuntimeCleanup, false);
  assert.equal((await visitor.config.get()).config.idleRuntimeCleanup, false);
} finally {
  await Promise.all([owner.close(), visitor.close()]);
}
assert.equal(owner.getConnectionState().status, "disposed");

const broken = createPaseoClient({
  ...options, localOwnerCredential: () => { throw new Error(process.env.SDK_LOCAL_OWNER); },
});
try {
  await assert.rejects(broken.connect(), /^Error: Could not authenticate as a local owner$/);
} finally {
  await broken.close();
}
"""


def exercise(binary, sdk, home):
    config = home / "config.json"
    password = "fixture-sdk-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password + "\n")
    config.write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file), "idleRuntimeCleanup": True,
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(home), "PATH": os.environ["PATH"], "TMPDIR": str(home), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        token = (home / "runtime/local-credential").read_text().strip()
        run = subprocess.run(
            ["node", "--input-type=module", "-e", PROBE, sdk, endpoint["listen"]],
            cwd=home, env={**env, "SDK_LOCAL_OWNER": token, "SDK_FIXTURE_PASSWORD": password},
            stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
        )
        assert token.encode() not in run.stderr + run.stdout
        assert password.encode() not in run.stderr + run.stdout
        assert run.returncode == 0, run.stderr.decode()
        saved = json.loads(config.read_text())
        assert saved["idleRuntimeCleanup"] is False
        assert saved["passwordFile"] == str(password_file)
    print("PASS: public SDK local owner and password configuration against the Rust daemon")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("sdk", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-sdk-config-") as temp:
        exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True), Path(temp))
