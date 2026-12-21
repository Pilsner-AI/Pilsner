#!/usr/bin/env python3
"""Exercise public SDK background discovery and replay against an isolated Rust host."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost
from sdk_agents_journey import provider


PROBE = r"""
import assert from "node:assert/strict";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [, sdk, listen, serverId, cwd, phase] = process.argv;
const { createPaseoClient } = await import(pathToFileURL(sdk).href);
const options = {
  url: "ws://" + listen + "/ws",
  password: process.env.SDK_FIXTURE_PASSWORD,
  connectTimeoutMs: 3000,
};
const filter = { includeBackground: true };
const provider = { provider: "codex/fixture-model" };
const combined = {
  source: { kind: "directory", path: cwd + "/hidden" },
  title: "Background workspace",
  background: true,
  idempotencyKey: "fixture-combined-background",
  agent: { cwd: cwd + "/hidden", config: provider, prompt: "Combined prompt" },
};

async function until(label, read) {
  const end = Date.now() + 8000;
  do {
    const value = await read();
    if (value) return value;
    await pause(25);
  } while (Date.now() < end);
  assert.fail(label);
}

const client = createPaseoClient(options);
try {
  await client.connect();
  if (phase === "baseline") {
    await assert.rejects(client.workspaces.list({ filter }), /Update the host.*background workspaces/i);
    await assert.rejects(client.agents.list({ filter }), /Update the host.*background workspaces/i);
    await assert.rejects(client.workspaces.create(combined), /Update the host.*background workspaces/i);
    assert.deepEqual((await client.workspaces.list()).entries, []);
    assert.deepEqual((await client.agents.list()).entries, []);
  } else if (phase === "create") {
    const visible = await client.workspaces.create({
      source: { kind: "directory", path: cwd + "/visible" },
      title: "Foreground workspace",
    });
    const ordinary = await visible.agents.create({ config: provider, prompt: "Foreground prompt" });
    assert.equal(ordinary.workspaceId, visible.id);
    assert.equal((await ordinary.waitForFinish(6000)).lastMessage, "Fixture reply: Foreground prompt");

    // Check the update delivered to each owned stream, including its distinct subscription.
    const visibleWorkspaces = await client.workspaces.list({ subscribe: {} });
    const visibleAgents = await client.agents.list({ subscribe: {} });
    const allWorkspaces = await client.workspaces.list({ filter, subscribe: {} });
    const allAgents = await client.agents.list({ filter, subscribe: {} });
    const events = [[], [], [], []];
    const watchers = [visibleWorkspaces, visibleAgents, allWorkspaces, allAgents];
    watchers.forEach(({ subscription }, i) => subscription.subscribe({
      snapshot: () => {},
      update: (event) => events[i].push(event),
    }));
    const workspaceSeen = (rows, wanted) => rows.some(
      e => e.type === "workspace_update" && e.payload.workspace?.id === wanted,
    );
    const agentSeen = (rows, wanted) => rows.some(
      e => e.type === "agent_update" && e.payload.agent?.id === wanted,
    );

    await assert.rejects(client.workspaces.create({
      ...combined, source: { kind: "directory", path: cwd + "/rejected" },
      idempotencyKey: "fixture-invalid-nested-background",
      agent: { ...combined.agent, cwd: cwd + "/rejected", background: true },
    }), /background on the workspace/i);
    const hidden = await client.workspaces.create(combined);
    assert.equal(hidden.current().background, true);
    assert.equal(hidden.directory, combined.agent.cwd);
    const first = await until("combined agent did not appear on opted-in fetch", async () =>
      (await client.agents.list({ filter })).entries.find(row => row.agent.workspaceId === hidden.id)?.agent);
    const handle = client.agents.ref(first.id);
    // The workspace hides its first agent without marking that agent as a helper.
    assert.equal(first.background, false);
    assert.deepEqual(handle.address, { serverId, agentId: first.id });
    const finish = await handle.waitForFinish(6000);
    assert.equal(finish.lastMessage, "Fixture reply: Combined prompt", JSON.stringify(finish));

    const helper = await visible.agents.create({
      config: provider, prompt: "Helper prompt", background: true,
    });
    assert.equal(helper.workspaceId, visible.id);
    assert.equal((await helper.refresh()).agent.background, true);
    assert.equal((await helper.waitForFinish(6000)).lastMessage, "Fixture reply: Helper prompt");

    await until("opted-in live discovery omitted a background workspace or agent", () =>
      workspaceSeen(events[2], hidden.id) &&
      agentSeen(events[3], helper.id) && agentSeen(events[3], first.id));
    assert.ok(events[2].some(e => e.payload.workspace?.id === hidden.id &&
      e.payload.subscriptionId === allWorkspaces.subscriptionId));
    assert.ok(events[3].some(e => e.payload.agent?.id === helper.id &&
      e.payload.subscriptionId === allAgents.subscriptionId));
    assert.ok(!workspaceSeen(events[0], hidden.id));
    assert.ok(!agentSeen(events[1], helper.id) && !agentSeen(events[1], first.id));
    assert.deepEqual((await client.workspaces.list()).entries.map(w => w.id), [visible.id]);
    assert.deepEqual((await client.agents.list()).entries.map(row => row.agent.id), [ordinary.id]);

    const exact = await client.workspaces.ref(hidden.id).refresh();
    assert.equal(exact.background, true);
    assert.equal((await client.agents.ref(first.id).refresh()).agent.workspaceId, hidden.id);

    // Visibility opts into discovery, but retains an independently selected workspace scope.
    const scoped = await client.agents.list({ filter: { ...filter, workspaceId: visible.id } });
    assert.deepEqual(scoped.entries.map(row => row.agent.id).sort(), [ordinary.id, helper.id].sort());
    const negative = await client.agents.list({ filter: { ...filter, workspaceId: "wks_ffffffffffffffff" } });
    assert.deepEqual(negative.entries, []);
    await Promise.all(watchers.map(({ subscription }) => subscription.release()));
    console.log(JSON.stringify({ hidden: hidden.id, first: first.id, helper: helper.id, visible: visible.id }));
  } else {
    const previous = JSON.parse(process.env.SDK_FIXTURE_CREATED);
    const replay = await client.workspaces.create(combined);
    assert.equal(replay.id, previous.hidden);
    assert.equal(replay.current().background, true);
    const all = await client.agents.list({ filter });
    assert.deepEqual(all.entries.filter(row => row.agent.workspaceId === previous.hidden)
      .map(row => row.agent.id), [previous.first]);
    const handle = client.agents.ref(previous.first);
    const page = await handle.timeline.refetch({ direction: "tail", limit: 20 });
    const text = page.entries.filter(row => row.item.type === "assistant_message")
      .map(row => row.item.text).join("");
    assert.equal(text, "Fixture reply: Combined prompt");
    assert.ok((await client.workspaces.list()).entries.every(w => w.id !== previous.hidden));
    assert.ok((await client.agents.list()).entries.every(row =>
      row.agent.id !== previous.first && row.agent.id !== previous.helper));
    assert.deepEqual((await client.workspaces.list({ filter })).entries.map(w => w.id).sort(),
      [previous.hidden, previous.visible].sort());
  }
} finally {
  await client.close();
}
"""


def exercise(binary, sdk, root, baseline):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    for name in ("visible", "hidden", "rejected"):
        (checkout / name).mkdir()
    password = "fixture-sdk-background-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password + "\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {
                "command": sys.executable, "probe": False,
                "args": ["-B", str(Path(__file__).resolve()), "--provider"],
                "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}],
                "defaultModel": "fixture-model",
            },
        },
    }))
    env = {"HOME": str(root), "PATH": os.environ["PATH"], "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    with FixtureHost(binary, home, env) as host:
        first = host.start()

        def probe(phase, endpoint, created=""):
            run = subprocess.run(
                ["node", "--input-type=module", "-e", PROBE, sdk,
                 endpoint["listen"], endpoint["serverId"], checkout, phase],
                cwd=checkout, stdin=subprocess.DEVNULL, capture_output=True, timeout=60,
                env={**env, "SDK_FIXTURE_PASSWORD": password, "SDK_FIXTURE_CREATED": created},
            )
            assert password.encode() not in run.stderr + run.stdout
            assert run.returncode == 0, run.stderr.decode()
            return run.stdout.decode()

        if baseline:
            probe("baseline", first)
            print("PASS: old host lacks background features and the SDK refuses without creating records")
        else:
            created = probe("create", first)
            second = host.restart()
            assert second["serverId"] == first["serverId"] and second["pid"] != first["pid"]
            probe("replay", second, created)
            print("PASS: SDK background creation, scoped discovery and live updates, and durable replay")


if __name__ == "__main__":
    if sys.argv[1:] == ["--provider", "app-server"]:
        provider()
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        parser.add_argument("sdk", type=Path)
        parser.add_argument("--baseline", action="store_true", help="verify the old host refuses background calls")
        args = parser.parse_args()
        os.umask(0o077)
        with tempfile.TemporaryDirectory(prefix="pilsner-sdk-background-") as temp:
            exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True),
                     Path(temp).resolve(), args.baseline)
