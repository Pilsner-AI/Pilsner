#!/usr/bin/env python3
"""Exercise SDK host registration and read routes against disposable paired hosts."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from mcp_voice_journey import Wire


PROBE = r"""
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [, sdk, binary, local, destination, listen, localId, remoteId, relay, phase,
  localAgentId, remoteAgentId, remoteWorkspaceId, directoryFixture] = process.argv;
const fixtures = JSON.parse(directoryFixture);
const { createPaseoClient } = await import(pathToFileURL(sdk).href);
// Observe the real outer transport without retaining frame payloads.
const openedRoutes = [];
const closedRoutes = new Set();
const workspaceRequests = new Map();
const NativeWebSocket = globalThis.WebSocket;
globalThis.WebSocket = class extends NativeWebSocket {
  constructor(...args) {
    super(...args);
    this.addEventListener("message", event => {
      if (typeof event.data !== "string") return;
      const frame = JSON.parse(event.data);
      if (frame.type !== "session") return;
      const { type, payload } = frame.message;
      if (type === "hosts.route.open.response" && typeof payload.routeId === "string") {
        openedRoutes.push(payload.routeId);
      }
      if (type === "hosts.route.closed") closedRoutes.add(payload.subscriptionId);
    });
  }
  send(data) {
    if (typeof data === "string") {
      const frame = JSON.parse(data);
      const request = frame.type === "session" ? frame.message : null;
      if (request?.type === "hosts.route.frame.request" && request.binary === false) {
        const inner = JSON.parse(request.data);
        if (inner.type === "session" && inner.message.type === "fetch_workspaces_request") {
          const count = workspaceRequests.get(request.routeId) ?? 0;
          workspaceRequests.set(request.routeId, count + 1);
        }
      }
    }
    return super.send(data);
  }
};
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
const routes = new Map();
const timeout = Symbol("deadline");
async function deadline(label, operation) {
  const stop = new AbortController();
  try {
    const result = await Promise.race([operation, pause(7000, timeout, { signal: stop.signal })]);
    if (result === timeout) assert.fail(label);
    return result;
  } finally {
    stop.abort();
  }
}
async function refuse(label, operation) {
  await assert.rejects(deadline(label + " did not return", operation), error =>
    error?.code !== "ERR_ASSERTION" && error?.name !== "AbortError");
}
async function routed(origin = owner) {
  const count = openedRoutes.length;
  const route = await deadline("could not open paired route", origin.hosts.client(remoteId));
  assert.equal(route.routeSignal?.aborted, false);
  assert.equal(openedRoutes.length, count + 1);
  routes.set(route, openedRoutes[count]);
  return route;
}
async function checkRemote(route) {
  const listing = await deadline("remote agent list stalled", route.agents.list({ scope: "active" }));
  assert.ok(listing.entries.some(row => row.agent.id === remoteAgentId));
  assert.ok(!listing.entries.some(row => row.agent.id === localAgentId));
  const agent = route.agents.ref(remoteAgentId);
  assert.deepEqual(agent.address, { serverId: remoteId, agentId: remoteAgentId });
  const current = await deadline("remote agent refresh stalled", agent.refresh());
  assert.equal(current.agent.id, remoteAgentId);
  assert.equal(agent.workspaceId, remoteWorkspaceId);
  const page = await deadline("remote timeline tail stalled",
    agent.timeline.refetch({ direction: "tail", limit: 20 }));
  const answer = page.entries.filter(row => row.item.type === "assistant_message")
    .map(row => row.item.text).join("");
  assert.equal(answer, "Fixture reply: paired SDK history");
  publicOnly([listing, current, page]);
}
async function checkPages(route) {
  const timeline = route.agents.ref(remoteAgentId).timeline;
  const read = (direction, cursor) => deadline("remote history " + direction + " stalled",
    timeline.refetch({ projection: "projected", direction, cursor, limit: 1 }));
  const tail = await read("tail");
  assert.ok(tail.hasOlder && !tail.hasNewer);
  const pages = [tail];
  while (pages[0].hasOlder) {
    assert.ok(pages.length < 20, "one fixture turn must have bounded history");
    const cursor = pages[0].startCursor;
    const previous = await read("before", cursor);
    assert.equal(previous.reset, false);
    assert.equal(previous.epoch, tail.epoch);
    assert.ok(previous.endCursor.seq < cursor.seq && previous.hasNewer);
    pages.unshift(previous);
  }
  const visible = pages.flatMap(page => page.entries);
  assert.deepEqual(visible.filter(row => row.item.type === "user_message")
    .map(row => row.item.text), ["paired SDK history"]);
  assert.equal(visible.filter(row => row.item.type === "assistant_message")
    .map(row => row.item.text).join(""), "Fixture reply: paired SDK history");
  assert.ok(pages.some(page => page.entries.length === 0),
    "a filtered event must still allow navigation");
  for (let i = 1; i < pages.length; i++) {
    const next = await read("after", pages[i - 1].endCursor);
    assert.deepEqual(next.startCursor, pages[i].startCursor);
    assert.deepEqual(next.endCursor, pages[i].endCursor);
    assert.deepEqual(next.entries, pages[i].entries);
  }
  const pastEnd = await read("after", tail.endCursor);
  assert.deepEqual(pastEnd.entries, []);
  assert.equal(pastEnd.hasNewer, false);
  assert.deepEqual(pastEnd.startCursor, tail.endCursor);
  publicOnly(pages);
}
async function checkDirectoryPages(route) {
  async function readPages(label, list, key, expected) {
    const ids = new Set();
    const cursors = new Set();
    let firstCursor;
    let cursor;
    for (let page = 0; page < expected.length; page++) {
      const result = await deadline(`${label} page stalled`, list({ limit: 1, ...(cursor ? { cursor } : {}) }));
      publicOnly(result);
      assert.equal(result.entries.length, 1, label);
      const id = key(result.entries[0]);
      assert.equal(typeof id, "string", `${label} omitted its ID`);
      assert.ok(!ids.has(id), `${label} repeated ${id}`);
      ids.add(id);
      const info = result.pageInfo;
      assert.equal(info.hasMore, page + 1 < expected.length, label);
      if (info.hasMore) {
        assert.equal(typeof info.nextCursor, "string", label);
        assert.ok(info.nextCursor && !cursors.has(info.nextCursor), label);
        cursors.add(info.nextCursor);
        cursor = info.nextCursor;
        firstCursor ??= cursor;
      } else {
        assert.equal(info.nextCursor, null, label);
      }
    }
    assert.deepEqual([...ids].sort(), [...expected].sort(), label);
    return firstCursor;
  }

  const agents = page => route.agents.list({ scope: "active", page });
  const workspaceSort = [{ key: "name", direction: "asc" }];
  const workspaces = page => route.workspaces.list({ page, sort: workspaceSort });
  const agentCursor = await readPages("agents", agents, row => row.agent.id, fixtures.agents);
  const routeId = routes.get(route);
  const previousWorkspaceRequests = workspaceRequests.get(routeId) ?? 0;
  const workspaceCursor = await readPages("workspaces", workspaces, row => row.id, fixtures.workspaces);
  assert.equal(workspaceRequests.get(routeId), previousWorkspaceRequests + fixtures.workspaces.length,
    "workspace pages must use the workspace directory request over the paired route");
  const filtered = await route.agents.list({ filter: { workspaceId: fixtures.workspaces[1] }, page: { limit: 2 } });
  assert.deepEqual(filtered.entries.map(row => row.agent.title).sort(), ["SDK page remote B", "SDK page remote C"]);
  for (const [label, operation] of [
    ["invalid agent cursor", () => agents({ limit: 1, cursor: "not-a-cursor" })],
    ["invalid workspace cursor", () => workspaces({ limit: 1, cursor: "not-a-cursor" })],
    ["agent cursor with a changed filter", () => route.agents.list({
      scope: "active", filter: { workspaceId: remoteWorkspaceId }, page: { limit: 1, cursor: agentCursor },
    })],
    ["workspace cursor with a changed filter", () => route.workspaces.list({
      filter: { query: "remote" }, page: { limit: 1, cursor: workspaceCursor }, sort: workspaceSort,
    })],
  ]) await refuse(label, operation());
  return { agentCursor, workspaceCursor };
}
async function checkLocal() {
  const listing = await owner.agents.list({ scope: "active" });
  assert.ok(listing.entries.some(row => row.agent.id === localAgentId));
  assert.ok(!listing.entries.some(row => row.agent.id === remoteAgentId));
  return listing;
}
async function routeEnded(route, checkClosed) {
  await until("expected the exact paired route to close", () => closedRoutes.has(routes.get(route)));
  await until("child must release its old grant", () => route.routeSignal.aborted);
  await refuse("read after grant loss", route.agents.list({ scope: "active" }));
  await checkClosed?.();
  await route.dispose();
  routes.delete(route);
}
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
    await assert.rejects(visitor.hosts.client(remoteId), unsupported);
    const self = await deadline("local host scope did not open", owner.hosts.client(localId));
    const selfListing = await self.agents.list({ scope: "active" });
    assert.ok(selfListing.entries.some(row => row.agent.id === localAgentId));
    assert.ok(!selfListing.entries.some(row => row.agent.id === remoteAgentId));
    await self.dispose();
    await refuse("route to unknown host", owner.hosts.client("srv_unknown_fixture"));
    await checkLocal();

    const primary = await routed();
    const independent = await routed();
    await Promise.all([checkRemote(primary), checkRemote(independent)]);
    await checkPages(primary);
    const directoryPages = await checkDirectoryPages(primary);
    await refuse("mutate over paired route", primary.agents.ref(remoteAgentId).archive());
    await refuse("nested paired route", primary.hosts.client(localId));
    await checkRemote(independent);
    await independent.dispose();
    routes.delete(independent);
    await refuse("read from disposed route", independent.agents.list({ scope: "active" }));
    await checkRemote(primary);
    await checkLocal();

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
    await routeEnded(primary);
    await refuse("new route to disabled registration", owner.hosts.client(remoteId));
    await checkLocal();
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

    const beforeReplacement = await routed();
    await checkRemote(beforeReplacement);
    const replacementDevice = pair("fixture-device-second", "Replacement build host");
    assert.notEqual(device, replacementDevice);
    const replacement = inspect(await changed(live, d => d.hosts[0]?.label === "Replacement build host"),
      "Replacement build host", replacementDevice);
    assert.notEqual(replacement.registrationId, first.registrationId);
    await routeEnded(beforeReplacement);
    await assert.rejects(other.hosts.probePairedHost(first.registrationId));
    const afterReplacement = await routed();
    await checkRemote(afterReplacement);
    const resumeAgents = () => afterReplacement.agents.list({
      scope: "active", page: { limit: 1, cursor: directoryPages.agentCursor },
    });
    const resumeWorkspaces = () => afterReplacement.workspaces.list({
      page: { limit: 1, cursor: directoryPages.workspaceCursor }, sort: [{ key: "name", direction: "asc" }],
    });
    assert.equal((await deadline("agent cursor stalled", resumeAgents())).entries.length, 1);
    assert.equal((await deadline("workspace cursor stalled", resumeWorkspaces())).entries.length, 1);
    assert.equal(cli(destination, ["host", "revoke", replacementDevice]).revoked, true);
    await routeEnded(afterReplacement, async () => {
      await Promise.all([
        refuse("agent directory cursor after revocation", resumeAgents()),
        refuse("workspace directory cursor after revocation", resumeWorkspaces()),
      ]);
    });
    await refuse("new route to revoked device", owner.hosts.client(remoteId));
    await checkLocal();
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
  await Promise.allSettled([...routes.keys()].map(route => route.dispose()));
  await Promise.all([owner.close(), other.close(), visitor.close()]);
}
"""


def exercise(binary, sdk, root, baseline):
    relay_path = binary.with_name("pilsner-relay")
    local, destination = root / "local", root / "destination"
    password = "fixture-sdk-hosts-" + uuid4().hex
    password_file = root / "password"
    password_file.write_text(password + "\n")
    fixture = Path(__file__).resolve().with_name("sdk_agents_journey.py")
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

        fixture_config = {} if baseline else {
            "providers": {
                **{name: {"disabled": True, "probe": False}
                   for name in ("claude", "copilot", "omp", "opencode", "pi")},
                "codex": {"command": "/usr/bin/python3", "probe": False,
                          "args": ["-B", str(fixture), "--provider"],
                          "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}]},
            },
        }
        self_ep = start(local, **fixture_config)
        remote_ep = start(destination, relayUrl=relay_url, **fixture_config)
        local_agent = remote_agent = remote_workspace = ""
        directory_fixture = {}
        if not baseline:
            def cli(home, *args):
                proc = subprocess.run([binary, "--home", home, "--json", *args],
                                      cwd=root, env=env, capture_output=True, check=True, timeout=30)
                return json.loads(proc.stdout)

            local_checkout, remote_checkout = root / "local-checkout", root / "remote-checkout"
            for checkout in (local_checkout, remote_checkout):
                checkout.mkdir(mode=0o700)
            local_workspace = cli(local, "workspace", "create", local_checkout)["id"]
            remote_workspace = cli(destination, "workspace", "create", remote_checkout)["id"]
            local_agent = cli(local, "rpc", "agent.create",
                              json.dumps({"workspaceId": local_workspace, "provider": "codex",
                                          "title": "Local SDK fixture"}))["id"]
            created = cli(destination, "run", "--workspace", remote_workspace, "--provider", "codex",
                          "--model", "fixture-model", "paired SDK history")
            assert created["status"] == "idle", created["status"]
            remote_agent = created["id"]
            extra_checkout = root / "second-remote-checkout"
            archived_checkout = root / "archived-remote-checkout"
            for checkout in (extra_checkout, archived_checkout):
                checkout.mkdir(mode=0o700)
            extra_workspace = cli(destination, "workspace", "create", extra_checkout)["id"]
            archived_workspace = cli(destination, "workspace", "create", archived_checkout)["id"]

            def idle_agent(workspace, title):
                return cli(destination, "rpc", "agent.create", json.dumps({
                    "workspaceId": workspace, "provider": "codex", "title": title,
                }))["id"]

            active_agents = [remote_agent,
                             idle_agent(remote_workspace, "SDK page remote A"),
                             idle_agent(extra_workspace, "SDK page remote B"),
                             idle_agent(extra_workspace, "SDK page remote C")]
            archived_agent = idle_agent(remote_workspace, "SDK archived agent")
            cli(destination, "rpc", "agent.archive", json.dumps({"id": archived_agent}))
            cli(destination, "rpc", "workspace.archive", json.dumps({"id": archived_workspace}))
            directory_fixture = {"agents": active_agents, "workspaces": [remote_workspace, extra_workspace]}
        token = (local / "runtime/local-credential").read_text().strip()
        with Wire(self_ep["listen"], token, "sdk-paired-route-feature") as wire:
            assert (wire.server_info.get("features", {}).get("pilsnerPairedHostRoutes") is True) == (not baseline)
        run = subprocess.run(
            ["node", "--input-type=module", "-e", PROBE, sdk, binary, local, destination,
             self_ep["listen"], self_ep["serverId"], remote_ep["serverId"], relay_url,
             "baseline" if baseline else "registered", local_agent, remote_agent, remote_workspace,
             json.dumps(directory_fixture)],
            cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=90,
            env={**env, "SDK_LOCAL_OWNER": token, "SDK_FIXTURE_PASSWORD": password},
        )
        assert all(secret.encode() not in run.stdout + run.stderr for secret in (password, token, relay_url))
        assert run.returncode == 0, run.stderr.decode()
    if baseline:
        print("PASS: baseline SDK declines unsupported host directory and leaves it empty")
    else:
        print("PASS: SDK host directory and read-only paired routes, isolation, disposal, disable, re-pair and revoke")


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
