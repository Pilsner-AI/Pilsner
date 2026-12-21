#!/usr/bin/env python3
"""Exercise the public SDK host registry against disposable paired CLI hosts."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost


PROBE = r"""
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [, sdk, binary, local, destination, listen, localId, remoteId, relay, phase] = process.argv;
const { createPaseoClient } = await import(pathToFileURL(sdk).href);
const options = { url: "ws://" + listen + "/ws", reconnect: { enabled: false }, connectTimeoutMs: 3000 };
const owner = createPaseoClient({ ...options, localOwnerCredential: () => process.env.SDK_LOCAL_OWNER });
const other = createPaseoClient({ ...options, localOwnerCredential: () => process.env.SDK_LOCAL_OWNER });
const visitor = createPaseoClient({ ...options, password: process.env.SDK_FIXTURE_PASSWORD });
function cli(home, args, input) {
  const run = spawnSync(binary, ["--home", home, "--json", ...args],
    { input, encoding: "utf8", timeout: 20000 });
  assert.equal(run.status, 0, "fixture CLI operation failed: " + args.slice(0, 2).join(" "));
  return JSON.parse(run.stdout);
}

function reject(code) {
  return error => error.code === code;
}
async function until(label, test) {
  const end = Date.now() + 6000;
  do {
    const value = test();
    if (value) return value;
    await pause(25);
  } while (Date.now() < end);
  assert.fail(label);
}
const secrets = [process.env.SDK_FIXTURE_PASSWORD, process.env.SDK_LOCAL_OWNER, relay];
function publicOnly(data) {
  const wire = JSON.stringify(data);
  for (const secret of secrets) assert.ok(!wire.includes(secret), "private registration data leaked");
  assert.ok(!wire.includes("fixture-device"));
}
function pair(name, label) {
  const invitation = cli(destination, ["host", "invite", "--interact"]).invitation;
  const args = ["host", "pair", "--name", name, "--label", label];
  const entry = cli(local, args, invitation);
  assert.equal(entry.id, remoteId);
  secrets.push(invitation, entry.device_id);
  return entry.device_id;
}
const empty = { self: { serverId: localId, label: "Pilsner" }, hosts: [] };
function inspect(directory, label, device) {
  publicOnly(directory);
  assert.deepEqual(directory.self, empty.self);
  assert.equal(directory.hosts.length, 1);
  const [host] = directory.hosts;
  assert.equal(host.serverId, remoteId);
  assert.equal(host.label, label);
  assert.equal(host.source.key, remoteId);
  assert.equal(host.source.id, "local-owner");
  assert.ok(host.registrationId && ![localId, remoteId, device].includes(host.registrationId));
  return host;
}
function observe() {
  const subscription = owner.hosts.observe();
  const updates = [];
  subscription.subscribe({ snapshot: () => {}, update: event => updates.push(event) });
  return { subscription, updates };
}
function changed(observer, predicate) {
  return until("expected hosts.changed on its owned stream", () =>
    observer.updates.find(event => event.type === "hosts.changed" &&
      event.payload.subscriptionId === observer.subscription.subscriptionId &&
      predicate(event.payload.directory))?.payload.directory);
}

try {
  await owner.connect();
  await visitor.connect();
  const unsupported = reject("unsupported_capability");
  if (phase === "baseline") {
    await assert.rejects(owner.hosts.list(), unsupported);
    assert.throws(() => owner.hosts.observe(), unsupported);
    assert.deepEqual(cli(local, ["host", "list"]), []);
  } else {
    await other.connect();
    assert.deepEqual(await owner.hosts.list(), empty);
    await assert.rejects(visitor.hosts.list(), unsupported);
    assert.throws(() => visitor.hosts.observe(), unsupported);
    await assert.rejects(visitor.hosts.probePairedHost("unknown"), unsupported);

    const released = observe();
    const live = observe();
    for (const observer of [released, live]) {
      const initial = await observer.subscription.ready;
      assert.deepEqual(initial.self, empty.self);
      assert.deepEqual(initial.hosts, []);
    }
    assert.notEqual(released.subscription.subscriptionId, live.subscription.subscriptionId);
    const device = pair("fixture-device-first", "Initial build host");
    const first = inspect(await owner.hosts.list(), "Initial build host", device);
    assert.equal(first.enabled, true);
    assert.deepEqual(first.metadata, {});
    assert.equal(inspect(await changed(released, d => d.hosts.length === 1),
      "Initial build host", device).registrationId, first.registrationId);
    await changed(live, d => d.hosts.length === 1);
    await released.subscription.release();
    const releasedCount = released.updates.length;
    const reachable = await other.hosts.probePairedHost(first.registrationId);
    assert.deepEqual(reachable, { registrationId: first.registrationId, reachable: true });
    publicOnly(reachable);
    await changed(live, d => d.hosts[0]?.lastOnlineAt != null);

    await assert.rejects(visitor.hosts.update(first.registrationId, { label: "Forbidden" }), unsupported);
    await assert.rejects(visitor.hosts.remove(first.registrationId), unsupported);
    await assert.rejects(other.hosts.add({ connection: "fixture-no-public-add" }), unsupported);
    await assert.rejects(other.hosts.client(remoteId), unsupported);

    cli(local, ["host", "update", remoteId, "--meta", "discard=old", "--meta", "keep=old"]);
    const beforeInvalid = await owner.hosts.list();
    const eventCount = live.updates.length;
    await assert.rejects(other.hosts.update(first.registrationId, {
      label: "Must not apply", metadata: { invalid: "x".repeat(4097) }, enabled: false,
    }));
    assert.deepEqual(await owner.hosts.list(), beforeInvalid);
    assert.ok(!live.updates.slice(eventCount).some(event =>
      event.payload?.directory?.hosts.some(host => host.label === "Must not apply")));
    const amended = await other.hosts.update(first.registrationId, {
      label: "Disabled fixture", metadata: { keep: "new", fresh: "present" }, enabled: false,
    });
    publicOnly(amended);
    assert.equal(amended.registrationId, first.registrationId);
    assert.equal(amended.label, "Disabled fixture");
    assert.equal(amended.enabled, false);
    assert.equal(amended.status, "disabled");
    await assert.rejects(other.hosts.probePairedHost(first.registrationId));
    assert.deepEqual(amended.metadata, { keep: "new", fresh: "present" });
    const visible = inspect(await changed(live, d => d.hosts[0]?.label === "Disabled fixture"),
      "Disabled fixture", device);
    assert.deepEqual(visible, amended);
    assert.deepEqual((await owner.hosts.list()).hosts, [amended]);
    assert.equal(released.updates.length, releasedCount);

    // Pairing is disabled while the existing registration is disabled.
    const enabled = await other.hosts.update(first.registrationId, { enabled: true });
    assert.equal(enabled.enabled, true);
    assert.equal(enabled.registrationId, first.registrationId);
    await changed(live, d => d.hosts[0]?.registrationId === first.registrationId &&
      d.hosts[0]?.enabled === true && d.hosts[0]?.label === "Disabled fixture");

    const replacementDevice = pair("fixture-device-second", "Replacement build host");
    assert.notEqual(device, replacementDevice);
    const replacement = inspect(await changed(live, d => d.hosts[0]?.label === "Replacement build host"),
      "Replacement build host", replacementDevice);
    assert.notEqual(replacement.registrationId, first.registrationId);
    await assert.rejects(other.hosts.probePairedHost(first.registrationId));
    assert.equal(cli(destination, ["host", "revoke", replacementDevice]).revoked, true);
    assert.deepEqual(await other.hosts.probePairedHost(replacement.registrationId), {
      registrationId: replacement.registrationId, reachable: false,
    });
    assert.equal(replacement.source.id, first.source.id);
    await assert.rejects(other.hosts.update(first.registrationId, { label: "Stale" }), reject("host_unknown"));
    await assert.rejects(other.hosts.remove(first.registrationId), reject("host_unknown"));
    assert.equal((await owner.hosts.list()).hosts[0].registrationId, replacement.registrationId);
    await other.hosts.remove(replacement.registrationId);
    assert.deepEqual(await changed(live, d => !d.hosts.length), empty);
    assert.deepEqual(await owner.hosts.list(), empty);
    assert.deepEqual(cli(local, ["host", "list"]), []);
    await live.subscription.release();

    const ticket = cli(destination, ["host", "invite"]).invitation;
    secrets.push(ticket);
    const devicesBefore = cli(destination, ["host", "devices"]).length;
    await assert.rejects(visitor.hosts.reviewPairedHostInvitation(ticket), unsupported);
    await assert.rejects(other.hosts.reviewPairedHostInvitation("not-an-invitation"));
    const review = () => owner.hosts.reviewPairedHostInvitation(ticket);
    const dismissed = await review();
    assert.equal(dismissed.serverId, remoteId);
    assert.equal(dismissed.relayOrigin, relay);
    assert.ok(dismissed.expiresAt > Date.now() && dismissed.expiresAt <= Date.now() + 120000);
    assert.deepEqual(Object.keys(dismissed).sort(), ["expiresAt", "relayOrigin", "reviewId", "serverId"]);
    assert.ok(!JSON.stringify(dismissed).includes(ticket));
    await owner.hosts.dismissPairedHostReview(dismissed.reviewId);
    const add = (api, id) => api.hosts.addReviewedHost(id, "fixture-device-reviewed", "Added by SDK");
    await assert.rejects(add(owner, dismissed.reviewId));
    const stale = await review();
    const current = await review();
    assert.notEqual(stale.reviewId, current.reviewId);
    await assert.rejects(add(owner, stale.reviewId));
    await assert.rejects(add(other, current.reviewId));
    await assert.rejects(add(visitor, current.reviewId), unsupported);
    assert.deepEqual(await other.hosts.list(), empty);
    assert.equal(cli(destination, ["host", "devices"]).length, devicesBefore);
    const saved = await add(owner, current.reviewId);
    publicOnly(saved);
    assert.equal(saved.serverId, remoteId);
    assert.equal(saved.label, "Added by SDK");
    await assert.rejects(add(owner, current.reviewId));
    assert.deepEqual((await other.hosts.list()).hosts, [saved]);
    assert.equal(cli(destination, ["host", "devices"]).length, devicesBefore + 1);
    const duplicate = await owner.hosts.reviewPairedHostInvitation(cli(destination, ["host", "invite"]).invitation);
    await assert.rejects(add(owner, duplicate.reviewId));
    assert.equal(cli(destination, ["host", "devices"]).length, devicesBefore + 1);
    await owner.hosts.remove(saved.registrationId);
  }
} finally {
  await Promise.all([owner.close(), other.close(), visitor.close()]);
}
"""


def exercise(binary, sdk, root, baseline):
    relay_path = binary.with_name("pilsner-relay")
    local, destination = root / "local", root / "destination"
    password = "fixture-sdk-hosts-" + uuid4().hex
    password_file = root / "password"
    password_file.write_text(password + "\n")
    env = {"PATH": os.environ["PATH"], "HOME": str(root), "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    with ExitStack() as stack:
        relay = stack.enter_context(subprocess.Popen(
            [relay_path, "--listen", "127.0.0.1:0"], stderr=subprocess.PIPE, text=True, env=env,
        ))

        def stop_relay():
            if relay.poll() is None:
                relay.terminate()
                try:
                    relay.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    relay.kill()
                    relay.wait(timeout=5)

        stack.callback(stop_relay)
        listening = relay.stderr.readline().strip().split()
        assert listening and listening[-1].startswith("127.0.0.1:")
        relay_url = "ws://" + listening[-1]

        def start(home, **config):
            home.mkdir()
            (home / "config.json").write_text(json.dumps({
                "listen": "127.0.0.1:0", "passwordFile": str(password_file),
                "providers": {name: {"disabled": True, "probe": False}
                              for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
                **config,
            }))
            return stack.enter_context(FixtureHost(binary, home, env)).start()

        self_ep = start(local)
        remote_ep = start(destination, relayUrl=relay_url)
        token = (local / "runtime/local-credential").read_text().strip()
        run = subprocess.run(
            ["node", "--input-type=module", "-e", PROBE, sdk, binary, local, destination,
             self_ep["listen"], self_ep["serverId"], remote_ep["serverId"], relay_url,
             "baseline" if baseline else "registered"],
            cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=90,
            env={**env, "SDK_LOCAL_OWNER": token, "SDK_FIXTURE_PASSWORD": password},
        )
        assert all(secret.encode() not in run.stdout + run.stderr for secret in (password, token, relay_url))
        assert run.returncode == 0, run.stderr.decode()
    if baseline:
        print("PASS: baseline SDK declines unsupported host directory and leaves it empty")
    else:
        print("PASS: owner-only SDK host list, update, observation, re-pair fencing, and removal")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("sdk", type=Path)
    parser.add_argument("--baseline", action="store_true", help="verify old-host capability refusal")
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-sdk-hosts-") as temp:
        exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True),
                 Path(temp).resolve(), args.baseline)
