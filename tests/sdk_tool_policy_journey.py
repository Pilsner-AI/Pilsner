#!/usr/bin/env python3
"""Check the public SDK tool policy against disposable Codex approval callbacks."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost


def provider(record):
    thread = "fixture-thread-" + os.environ["PILSNER_AGENT_ID"]
    turn = None
    pending = {}

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    for line in sys.stdin:
        message = json.loads(line)
        match message.get("method"):
            case "initialize":
                emit(id=message["id"], result={"userAgent": "codex/0.159.0"})
            case "initialized":
                continue
            case "thread/start" | "thread/resume":
                emit(id=message["id"], result={"thread": {"id": thread}})
            case "turn/start":
                assert not pending
                turn = "fixture-turn-" + uuid4().hex
                prompt = message["params"]["input"][0]["text"]
                calls = {
                    "automatic": ["command", "fileChange", "command", "question", "protected"],
                    "after restart": ["command", "fileChange"],
                    "ask": ["fileChange"],
                }[prompt]
                emit(id=message["id"], result={"turn": {"id": turn}})
                emit(method="turn/started", params={"threadId": thread, "turn": {"id": turn}})
                for i, kind in enumerate(calls):
                    callback = f"{turn}-{i}"
                    pending[callback] = {"prompt": prompt, "index": i, "kind": kind}
                    if kind in ("question", "protected"):
                        emit(id=callback, method="item/tool/requestUserInput",
                             params={"threadId": thread, "turnId": turn, "itemId": callback,
                                     "name": "CodexBash", "questions": [{
                                         "id": "q", "header": "CodexBash", "question": "fixture-private-question",
                                         "isSecret": kind == "protected",
                                     }]})
                        continue
                    # A provider callback only: this fixture executes no command or file change.
                    emit(id=callback, method=f"item/{kind if kind != 'command' else 'commandExecution'}/requestApproval",
                         params={"threadId": thread, "turnId": turn, "itemId": callback,
                                 "command": "fixture operation", "reason": "synthetic approval"})
            case None:
                row = pending.pop(message["id"])
                if row["kind"] in ("question", "protected"):
                    assert message["result"] == {"answers": {}}
                    decision = "unanswered"
                else:
                    decision = message["result"]["decision"]
                    assert decision in ("accept", "decline"), decision
                with record.open("a", encoding="utf-8") as log:
                    print(json.dumps({**row, "decision": decision}), file=log)
                if not pending:
                    emit(method="turn/completed", params={
                        "threadId": thread, "turn": {"id": turn, "status": "completed"},
                    })
            case other:
                raise AssertionError(other)


PROBE = r"""
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [, sdk, listen, cwd, record, phase] = process.argv;
const { createPaseoClient } = await import(pathToFileURL(sdk).href);
const client = createPaseoClient({
  url: "ws://" + listen + "/ws",
  localOwnerCredential: () => process.env.SDK_FIXTURE_OWNER,
  connectTimeoutMs: 3000,
});
const create = policy => client.agents.create({
  cwd, config: { provider: "codex/fixture-model", toolPolicy: policy },
});
const deny = { preapproved: [{ kind: "tool", name: "CodexBash" }], unmatched: "deny" };

async function until(label, predicate) {
  const end = Date.now() + 7000;
  do {
    const value = await predicate();
    if (value) return value;
    await pause(25);
  } while (Date.now() < end);
  assert.fail(label);
}
function decisions(prompt) {
  return readFileSync(record, "utf8").split("\n").filter(Boolean).map(JSON.parse)
    .filter(row => row.prompt === prompt).sort((a, b) => a.index - b.index)
    .map(({ kind, decision }) => [kind, decision]);
}
function checkTurn(result) {
  assert.equal(result.status, "idle");
  assert.equal(result.error, null);
  assert.deepEqual(result.final.pendingPermissions, []);
}
async function assertAutomatic(agent, prompt, expected) {
  const running = agent.run(prompt, { timeoutMs: 8000 });
  checkTurn(await running);
  assert.deepEqual(decisions(prompt), expected);
  const log = await agent.timeline.refetch({ direction: "tail", limit: 60 });
  assert.ok(!JSON.stringify(log.entries).includes("fixture-private-question"));
  assert.ok(!log.entries.some(row => row.item.type === "permission_requested"),
    "automatic approval should not create a manual permit");
}
try {
  await client.connect();
  if (phase === "baseline") {
    await assert.rejects(create(deny), /Update the host to use this tool policy/);
    assert.deepEqual((await client.agents.list()).entries, []);
    assert.equal(readFileSync(record, "utf8"), "");
  } else if (phase === "create") {
    const guarded = await create(deny);
    await assertAutomatic(guarded, "automatic", [
      ["command", "accept"], ["fileChange", "decline"], ["command", "accept"],
      ["question", "unanswered"], ["protected", "unanswered"],
    ]);

    const asking = await create({ preapproved: deny.preapproved, unmatched: "ask" });
    // While the synthetic provider waits, only the explicit user decision may unblock it.
    const waiting = await asking.run("ask", { timeoutMs: 8000 });
    assert.equal(waiting.status, "permission");
    const [pending] = waiting.final.pendingPermissions;
    assert.equal(pending.provider, "codex");
    assert.equal(pending.kind, "tool");
    assert.deepEqual(decisions("ask"), []);
    await asking.respondToPermission({ requestId: pending.id, response: { behavior: "allow" } });
    await until("explicit permission did not settle", async () =>
      (await asking.refresh()).agent.pendingPermissions.length === 0);
    checkTurn(await asking.waitForFinish(8000));
    assert.deepEqual(decisions("ask"), [["fileChange", "accept"]]);
    assert.deepEqual((await asking.refresh()).agent.pendingPermissions, []);
    console.log(JSON.stringify({ guarded: guarded.id }));
  } else {
    // Reuse the saved agent without sending the tool policy again.
    const { guarded } = JSON.parse(process.env.SDK_FIXTURE_SAVED);
    const agent = client.agents.ref(guarded);
    assert.equal((await agent.refresh()).agent.id, guarded);
    await assertAutomatic(agent, "after restart", [["command", "accept"], ["fileChange", "decline"]]);
  }
} finally {
  await client.close();
}
"""


def exercise(binary, sdk, root, baseline):
    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    record = root / "decisions.jsonl"
    record.touch()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "copilot", "omp", "opencode", "pi")},
            "codex": {
                "command": sys.executable, "probe": False,
                "args": ["-B", str(Path(__file__).resolve()), "--provider", str(record)],
                "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}],
                "defaultModel": "fixture-model",
            },
        },
    }))
    env = {"HOME": str(root), "PATH": os.environ["PATH"], "TMPDIR": str(root), "LANG": "C.UTF-8",
           "TOKIO_WORKER_THREADS": "2", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    with FixtureHost(binary, home, env) as host:
        first = host.start()

        def probe(endpoint, phase, saved=""):
            token = (home / "runtime/local-credential").read_text().strip()
            run = subprocess.run(
                ["node", "--input-type=module", "-e", PROBE, sdk,
                 endpoint["listen"], checkout, record, phase],
                cwd=checkout, stdin=subprocess.DEVNULL, capture_output=True, timeout=45,
                env={**env, "SDK_FIXTURE_OWNER": token, "SDK_FIXTURE_SAVED": saved},
            )
            assert token.encode() not in run.stderr + run.stdout
            assert run.returncode == 0, run.stderr.decode()
            return run.stdout.decode()

        if baseline:
            probe(first, "baseline")
            print("PASS: old host refuses SDK tool policy without creating an agent or invoking a provider")
        else:
            saved = probe(first, "create")
            replacement = host.restart()
            assert replacement["pid"] != first["pid"]
            assert replacement["serverId"] == first["serverId"]
            probe(replacement, "restart", saved)
            print("PASS: native allow-once and deny, interactive ask, and persisted policy after restart")


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--provider" and sys.argv[3] == "app-server":
        provider(Path(sys.argv[2]))
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        parser.add_argument("sdk", type=Path)
        parser.add_argument("--baseline", action="store_true")
        args = parser.parse_args()
        os.umask(0o077)
        with tempfile.TemporaryDirectory(prefix="pilsner-sdk-tool-policy-") as temp:
            exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True),
                     Path(temp).resolve(), args.baseline)
