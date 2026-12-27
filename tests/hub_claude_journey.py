#!/usr/bin/env python3
"""Run an actual Claude Code CLI against disposable Hub, model and reply endpoints."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

import claude_loopback_model as model
from hub_trigger_outputs_journey import exercise


def respond(document, root, number, tools):
    messages = document["messages"]
    matches = [(i, match[1]) for i, msg in enumerate(messages) if msg["role"] == "user"
               for match in re.finditer(r"Hub execution ID: ([a-f0-9-]{36})", json.dumps(msg))]
    if not matches:
        return "unrelated", {"type": "text", "text": "OK"}, []
    start, execution = matches[-1]
    prefix = "mcp__pilsner_hub_trigger__"
    assert prefix + "reply" in tools and prefix + "finish_execution" in tools
    results = []
    calls = {}
    for message in messages[start + 1:]:
        if not isinstance(message["content"], list):
            continue
        for block in message["content"]:
            if block["type"] == "tool_use":
                calls[block["id"]] = block["name"]
            if block["type"] == "tool_result" and block["tool_use_id"] in calls:
                results.append((calls[block["tool_use_id"]], bool(block.get("is_error")), ""))
    if not results:
        block = model.tool_call(number, prefix + "reply", {
            "executionId": execution, "content": "fixture reply " + execution,
        })
    elif results[0][:2] != (prefix + "reply", False) or len(results) > 12:
        block = {"type": "text", "text": "DELIVERY_FAILED"}
    elif results[-1][:2] == (prefix + "finish_execution", False):
        block = {"type": "text", "text": "DELIVERY_CONFIRMED"}
    else:
        time.sleep(0.3)
        block = model.tool_call(number, prefix + "finish_execution", {"executionId": execution})
    return execution, block, results


def run(binary, claude, root):
    config = root / "config"
    config.mkdir(mode=0o700)
    with subprocess.Popen([sys.executable, "-Bu", __file__, "--model", str(root)],
                          stdout=subprocess.PIPE, text=True) as endpoint:
        try:
            port = int(endpoint.stdout.readline())
            profile = {
                "command": str(claude), "probe": False,
                "models": [{"id": "haiku", "label": "Claude Haiku", "isDefault": True}],
                "defaultModel": "haiku",
                "env": {"CLAUDE_CONFIG_DIR": str(config), "ANTHROPIC_API_KEY": "fixture-only",
                        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}", "ENABLE_TOOL_SEARCH": "false",
                        "DISABLE_TELEMETRY": "1", "DISABLE_NON_ESSENTIAL_MODEL_CALLS": "1"},
            }
            exercise(binary, root, claude=profile)
            records = [json.loads(line) for line in (root / "requests.jsonl").read_text().splitlines()]
            done = [r["case"] for r in records if r["text"] == "DELIVERY_CONFIRMED"]
            assert len(done) == len(set(done)) == 2
            assert not any(r["text"] == "DELIVERY_FAILED" for r in records)
            print("PASS: Claude Code delivered and completed both scoped Hub arrivals across archive")
        finally:
            endpoint.terminate()


if __name__ == "__main__":
    if os.environ.get("PILSNER_OFFLINE") != "1":
        sys.exit("Run inside the offline launcher")
    if sys.argv[1] == "--model":
        model.reply = respond
        model.serve(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-hub-claude-") as directory:
            run(Path(sys.argv[1]).resolve(strict=True), Path(sys.argv[2]).resolve(strict=True),
                Path(directory))
