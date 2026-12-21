#!/usr/bin/env python3
"""Check that synthetic ACP approvals cannot gain trust through display fields."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

def provider(record):
    session = "acp-policy-fixture"
    pending = {}

    def emit(**fields):
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

    for line in sys.stdin:
        message = json.loads(line)
        match message.get("method"):
            case "initialize":
                emit(id=message["id"], result={
                    "protocolVersion": 1, "agentCapabilities": {"loadSession": True},
                })
            case "session/new" | "session/load":
                emit(id=message["id"], result={"sessionId": session, "models": {
                    "currentModelId": "fixture-model",
                    "availableModels": [{"modelId": "fixture-model", "name": "Fixture"}],
                }})
            case "session/prompt":
                assert not pending
                params = message["params"]
                assert params["sessionId"] == session
                scenario = params["prompt"][0]["text"]
                title = {"deny native": "CodexBash", "deny mcp": "mcp__fixture__read",
                         "ask native": "CodexBash"}[scenario]
                callback = "callback-" + scenario
                pending[callback] = (message["id"], scenario)
                # Both names are untrusted display or argument data in ACP.
                emit(id=callback, method="session/request_permission", params={
                    "sessionId": session,
                    "toolCall": {"toolCallId": "fixture-tool", "title": title, "kind": "execute",
                                 "rawInput": {"name": title, "mcp": {"server": "fixture", "tool": "read"}}},
                    "options": [
                        {"optionId": "yes-once", "kind": "allow_once", "name": "Allow once"},
                        {"optionId": "never", "kind": "reject_once", "name": "Deny"},
                        {"optionId": "always", "kind": "allow_always", "name": "Allow always"},
                    ],
                })
            case None:
                prompt_id, scenario = pending.pop(message["id"])
                with record.open("a", encoding="utf-8") as log:
                    print(json.dumps({"scenario": scenario, "outcome": message["result"]["outcome"]}), file=log)
                emit(id=prompt_id, result={"stopReason": "end_turn"})
            case other:
                raise AssertionError(other)


PROBE = r"""
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [, sdk, listen, cwd, record] = process.argv;
const { createPaseoClient } = await import(pathToFileURL(sdk).href);
const client = createPaseoClient({
  url: "ws://" + listen + "/ws",
  localOwnerCredential: () => process.env.SDK_FIXTURE_OWNER,
  connectTimeoutMs: 3000,
});
const preapproved = [{ kind: "tool", name: "CodexBash" },
  { kind: "mcp", server: "fixture", tool: "read" }];
const create = unmatched => client.agents.create({
  cwd, config: { provider: "fixture-acp/fixture-model", toolPolicy: { preapproved, unmatched } },
});
function outcome(scenario) {
  return readFileSync(record, "utf8").split("\n").filter(Boolean).map(JSON.parse)
    .filter(row => row.scenario === scenario).map(row => row.outcome);
}
function check(result) {
  assert.equal(result.status, "idle", result.error ?? result.final.lastError?.message ?? result.status);
  assert.equal(result.error, null);
  assert.deepEqual(result.final.pendingPermissions, []);
}
try {
  await client.connect();
  const denied = await create("deny");
  for (const scenario of ["deny native", "deny mcp"]) {
    check(await denied.run(scenario, { timeoutMs: 8000 }));
    assert.deepEqual(outcome(scenario), [{ outcome: "selected", optionId: "never" }]);
  }
  const history = await denied.timeline.refetch({ direction: "tail", limit: 60 });
  assert.ok(!history.entries.some(row => row.item.type === "permission_requested"));

  const asking = await create("ask");
  const running = asking.run("ask native", { timeoutMs: 8000 });
  const deadline = Date.now() + 5000;
  let pending;
  while (Date.now() < deadline) {
    pending = (await asking.refresh()).agent.pendingPermissions[0];
    if (pending) break;
    await pause(25);
  }
  assert.ok(pending, "unmatched ACP callback did not wait for its owner");
  assert.equal(pending.title, "CodexBash");
  assert.deepEqual(outcome("ask native"), []);
  await asking.respondToPermission({ requestId: pending.id, response: { behavior: "allow" } });
  const first = await running;
  if (first.status === "permission")
    check(await asking.waitForFinish(8000));
  else
    check(first);
  assert.deepEqual(outcome("ask native"), [{ outcome: "selected", optionId: "yes-once" }]);
} finally {
  await client.close();
}
"""


def exercise(binary, sdk, root):
    from mcp_fixture import FixtureHost

    home, checkout = root / "home", root / "checkout"
    home.mkdir()
    checkout.mkdir()
    record = root / "decisions.jsonl"
    record.touch()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {
            **{name: {"disabled": True, "probe": False}
               for name in ("claude", "codex", "copilot", "omp", "opencode", "pi")},
            "fixture-acp": {
                "adapter": "acp", "command": sys.executable, "probe": False,
                "args": ["-I", "-B", str(Path(__file__).resolve()), "--provider", str(record)],
                "models": [{"id": "fixture-model", "label": "Fixture", "isDefault": True}],
                "defaultModel": "fixture-model",
            },
        },
    }))
    env = {"HOME": str(root), "PATH": os.environ["PATH"], "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        token = (home / "runtime/local-credential").read_text().strip()
        run = subprocess.run(
            ["node", "--input-type=module", "-e", PROBE, sdk, endpoint["listen"], checkout, record],
            cwd=checkout, stdin=subprocess.DEVNULL, capture_output=True, timeout=45,
            env={**env, "SDK_FIXTURE_OWNER": token},
        )
        assert token.encode() not in run.stderr + run.stdout
        assert run.returncode == 0, run.stderr.decode()
    print("PASS: unmatched ACP callbacks deny or ask despite synthetic native and MCP display names")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--provider":
        provider(Path(sys.argv[2]))
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        parser.add_argument("sdk", type=Path)
        args = parser.parse_args()
        os.umask(0o077)
        with tempfile.TemporaryDirectory(prefix="pilsner-sdk-acp-policy-") as temp:
            exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True), Path(temp))
