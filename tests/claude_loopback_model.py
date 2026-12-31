#!/usr/bin/env python3
"""Deterministic Anthropic Messages service for a disposable Claude Code CLI."""

import json
import re
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import count
from pathlib import Path
from urllib.parse import urlsplit


DESCRIPTION = "Inspect the Orchard fixture project"
PLAN = "# Update the project README\n\nAppend one line, Hello, to README.md.\n"
README = "# Orchard fixture\n\nOrchard inventories community gardens.\n"
INSPECTION_FILES = {
    "README.md": README,
    "docs/product.md": "Community gardeners track shared plots.\n",
    "docs/architecture.md": "A local index reads a directory of plot records.\n",
    "package.json": '{"name":"orchard-fixture","private":true}\n',
}
REPORT = ("What Orchard is\nA community garden inventory.\n\n"
          "Who it is for\nCommunity gardeners with shared plots.\n\n"
          "How it works\nA local index reads plot records.\n\n"
          "Repository structure\nDocumentation lives under docs; package.json names the project.\n")


def tool_call(number, name, arguments):
    return {"type": "tool_use", "id": f"toolu_fixture_{number}", "name": name, "input": arguments}


BROWSER_REQUESTS = {
    "Do not ask questions. Produce a concise plan to append the line 'Hello' to README.md, then present it for approval. Do not implement it.": "CLAUDE_FIXTURE_BROWSER_PLAN",
    "Do not implement anything. Reply exactly CLAUDE_STEER_RECEIVED and stop.": "CLAUDE_FIXTURE_STEER",
    "Use TaskCreate to create exactly two tasks named Claude inventory alpha and Claude inventory beta. Use TaskUpdate to mark each in_progress and then completed. Do not use subagents, shell commands, or edit files. Finish with TASKS_COMPLETE.": "CLAUDE_FIXTURE_TASKS",
    "Use Bash with run_in_background to run exactly sleep 120. Do not wait for it. Reply SPAWNED immediately.": "CLAUDE_FIXTURE_BACKGROUND",
    "Use Bash with run_in_background to start sleep 180 and sleep 181 as two separate background commands. Do not wait for them. Reply SPAWNED immediately.": "CLAUDE_FIXTURE_BACKGROUND_DUAL",
    'Use exactly two separate Monitor tool calls, each with command `sleep 150`, timeout_ms 150000, persistent false, descriptions "probe monitor one" and "probe monitor two". Launch both independently, do not wait, then reply SPAWNED. Do not use any other tools.': "CLAUDE_FIXTURE_MONITOR_DUAL",
    'Use Monitor with command `sleep 150`, timeout_ms 150000, persistent false, description "Watch the build". Do not wait; reply SPAWNED. Do not use other tools.': "CLAUDE_FIXTURE_MONITOR_SINGLE",
    "Reply exactly HELLO without stopping the background command.": "CLAUDE_FIXTURE_HELLO",
    "Reply exactly HELLO without stopping the background monitor.": "CLAUDE_FIXTURE_HELLO",
    "Use Bash to run sleep 20 in the foreground, then reply WAITED.": "CLAUDE_FIXTURE_WAITED",
    "Reply exactly INTERRUPTED without stopping the background monitor.": "CLAUDE_FIXTURE_INTERRUPTED",
}


def reply(document, root, number, tools):
    messages = document["messages"]
    markers = []
    for index, message in enumerate(messages):
        if message["role"] != "user":
            continue
        blocks = message["content"]
        texts = [blocks] if isinstance(blocks, str) else [
            block.get("text", "") for block in blocks if block["type"] == "text"]
        for text in texts:
            # Claude may surround the submitted text with its own reminders.
            prompt = re.sub(r"<system-reminder>.*?</system-reminder>", "", text, flags=re.S).strip()
            if prompt in BROWSER_REQUESTS:
                markers.append((index, BROWSER_REQUESTS[prompt]))
        text = "\n".join(texts)
        markers.extend((index, marker) for marker in
                       re.findall(r"\bCLAUDE_FIXTURE_[A-Z_]+\b", text))
    if not markers:
        return "unrelated", {"type": "text", "text": "CLAUDE_FIXTURE_READY"}, []
    start, marker = markers[-1]
    calls = {
        block["id"]: block["name"]
        for message in messages[start + 1:] if message["role"] == "assistant"
        for block in message["content"] if block["type"] == "tool_use"
    }
    results = [
        (calls[block["tool_use_id"]], bool(block.get("is_error")),
         block["content"] if isinstance(block["content"], str) else json.dumps(block["content"]))
        for message in messages[start + 1:] if message["role"] == "user"
        and isinstance(message["content"], list)
        for block in message["content"] if block["type"] == "tool_result"
        and block["tool_use_id"] in calls
    ]
    names = [name for name, _, _ in results]
    project = root / "project"
    if marker in ("CLAUDE_FIXTURE_REJECT", "CLAUDE_FIXTURE_APPROVE", "CLAUDE_FIXTURE_BROWSER_PLAN"):
        if "Write" not in names:
            text = json.dumps(messages)
            pattern = re.escape(str(root / "config" / "plans")) + r"/[A-Za-z0-9_-]+\.md"
            plan_path = re.search(pattern, text)
            assert plan_path, "Claude did not name a plan file"
            return marker, tool_call(number, "Write", {
                "file_path": plan_path[0], "content": PLAN}), results
        if "ExitPlanMode" not in names:
            return marker, tool_call(number, "ExitPlanMode", {}), results
        rejected = next(error for name, error, _ in results if name == "ExitPlanMode")
        if marker == "CLAUDE_FIXTURE_BROWSER_PLAN":
            # This browser fixture never writes to the project, even on approval.
            answer = "PLAN_REJECTED" if rejected else "UNEXPECTED_PLAN_APPROVAL"
        elif rejected:
            answer = "PLAN_REJECTED"
        elif "Read" not in names:
            return marker, tool_call(number, "Read", {"file_path": str(project / "README.md")}), results
        elif names.count("Write") == 1:
            return marker, tool_call(number, "Write", {
                "file_path": str(project / "README.md"), "content": README + "Hello\n"}), results
        else:
            answer = "PLAN_IMPLEMENTED" if not results[-1][1] else "PLAN_WRITE_FAILED"
    elif marker == "CLAUDE_FIXTURE_STEER":
        answer = "CLAUDE_STEER_RECEIVED"
    elif marker == "CLAUDE_FIXTURE_TASKS":
        assert all(not error for _, error, _ in results), results
        created = [description for name, _, description in results if name == "TaskCreate"]
        if len(created) < 2:
            name = "Claude inventory " + ("alpha", "beta")[len(created)]
            assert "TaskCreate" in tools, sorted(tools)
            return marker, tool_call(number, "TaskCreate", {
                "subject": name, "description": name, "activeForm": f"Reviewing {name}"}), results
        index = names.count("TaskUpdate")
        if index < 4:
            candidates = re.findall(r"Task #([0-9]+)", created[index // 2])
            assert candidates, created
            return marker, tool_call(number, "TaskUpdate", {
                "taskId": candidates[0], "status": ("in_progress", "completed")[index % 2]}), results
        answer = "TASKS_COMPLETE"
    elif marker == "CLAUDE_FIXTURE_BACKGROUND":
        if "Bash" not in names:
            assert "Bash" in tools, sorted(tools)
            return marker, tool_call(number, "Bash", {
                "command": "sleep 120", "description": "Run the background fixture",
                "run_in_background": True,
            }), results
        assert all(not error for _, error, _ in results), results
        answer = "SPAWNED"
    elif marker == "CLAUDE_FIXTURE_BACKGROUND_DUAL":
        if names.count("Bash") < 2:
            assert "Bash" in tools, sorted(tools)
            command = "sleep 180" if names.count("Bash") == 0 else "sleep 181"
            return marker, tool_call(number, "Bash", {
                "command": command, "description": f"Run {command} in the background",
                "run_in_background": True,
            }), results
        assert all(not error for _, error, _ in results), results
        answer = "SPAWNED"
    elif marker == "CLAUDE_FIXTURE_MONITOR_DUAL":
        if names.count("Monitor") < 2:
            assert "Monitor" in tools, sorted(tools)
            index = names.count("Monitor")
            return marker, tool_call(number, "Monitor", {
                "command": "sleep 150", "timeout_ms": 150000, "persistent": False,
                "description": f"probe monitor {'one' if index == 0 else 'two'}",
            }), results
        assert all(not error for _, error, _ in results), results
        answer = "SPAWNED"
    elif marker == "CLAUDE_FIXTURE_MONITOR_SINGLE":
        if "Monitor" not in names:
            assert "Monitor" in tools, sorted(tools)
            return marker, tool_call(number, "Monitor", {
                "command": "sleep 150", "timeout_ms": 150000, "persistent": False,
                "description": "Watch the build",
            }), results
        assert all(not error for _, error, _ in results), results
        answer = "SPAWNED"
    elif marker == "CLAUDE_FIXTURE_HELLO":
        answer = "HELLO"
    elif marker == "CLAUDE_FIXTURE_WAITED":
        if "Bash" not in names:
            assert "Bash" in tools, sorted(tools)
            return marker, tool_call(number, "Bash", {
                "command": "sleep 20", "description": "Run the foreground fixture",
                "run_in_background": False,
            }), results
        answer = "WAITED"
    elif marker == "CLAUDE_FIXTURE_INTERRUPTED":
        answer = "INTERRUPTED"
    elif marker == "CLAUDE_FIXTURE_REWIND_WRITE":
        if "Write" not in names:
            return marker, tool_call(number, "Write", {
                "file_path": str(project / "qa.txt"), "content": "CLAUDE_NATIVE_CHECKPOINT\n"}), results
        assert not results[-1][1], results[-1]
        answer = marker
    elif marker == "CLAUDE_FIXTURE_WORKFLOW_ROW":
        if "Workflow" not in names:
            return marker, tool_call(number, "Workflow", {
                "scriptPath": str(project / "workflow-row.js"), "args": "{}"}), results
        deadline = time.monotonic() + 45
        while not results[-1][1] and time.monotonic() < deadline:
            journals = (root / "config" / "projects").glob("*/*/subagents/workflows/*/journal.jsonl")
            if any("ORCHARD_WORKFLOW_ROW_OK" in journal.read_text() for journal in journals):
                break
            time.sleep(0.1)
        else:
            return marker, {"type": "text", "text": "ORCHARD_WORKFLOW_FAILED"}, results
        answer = "ORCHARD_WORKFLOW_DONE"
    elif marker == "CLAUDE_FIXTURE_WORKFLOW_ROW_CHILD":
        deadline = time.monotonic() + 35
        while not (root / "release-workflow").exists() and time.monotonic() < deadline:
            time.sleep(0.1)
        assert (root / "release-workflow").exists(), "Browser did not release the workflow"
        if "StructuredOutput" in tools and "StructuredOutput" not in names:
            return marker, tool_call(number, "StructuredOutput", {"marker": "ORCHARD_WORKFLOW_ROW_OK"}), results
        answer = '{"marker":"ORCHARD_WORKFLOW_ROW_OK"}'
    elif marker in ("CLAUDE_FIXTURE_TREE_ROOT", "CLAUDE_FIXTURE_TREE_DIRECT"):
        root_turn = marker.endswith("_ROOT")
        if "Agent" not in names and "Task" not in names:
            tool = "Agent" if "Agent" in tools else "Task"
            return marker, tool_call(number, tool, {
                "description": "Orchard direct owner" if root_turn else "Orchard nested owner",
                "name": "direct_owner" if root_turn else "nested_owner",
                "subagent_type": "general-purpose",
                "prompt": "CLAUDE_FIXTURE_TREE_DIRECT" if root_turn else "CLAUDE_FIXTURE_TREE_NESTED",
            }), results
        expected = "ORCHARD_DIRECT_DONE" if root_turn else "ORCHARD_NESTED_DONE"
        deadline = time.monotonic() + 27
        while not results[-1][1] and time.monotonic() < deadline:
            files = (root / "config" / "projects").glob("*/*/subagents/agent-*.jsonl")
            if any(expected in path.read_text() for path in files):
                break
            time.sleep(0.1)
        else:
            return marker, {"type": "text", "text": "ORCHARD_TREE_FAILED"}, results
        answer = "ORCHARD_ROOT_DONE" if root_turn else "ORCHARD_DIRECT_DONE"
    elif marker == "CLAUDE_FIXTURE_TREE_NESTED":
        if "Bash" not in names:
            return marker, tool_call(number, "Bash", {
                "command": "sleep 1; printf 'ORCHARD_NESTED_BACKGROUND_SENTINEL\\n'",
                "description": "Run the Orchard background fixture",
                "run_in_background": True,
            }), results
        if names.count("Bash") == 1:
            return marker, tool_call(number, "Bash", {
                "command": "sleep 4", "description": "Wait while the Orchard background task settles",
                "run_in_background": False,
            }), results
        deadline = time.monotonic() + 12
        while not results[-1][1] and time.monotonic() < deadline:
            outputs = root.glob("claude-*/*/*/tasks/*.output")
            if any("ORCHARD_NESTED_BACKGROUND_SENTINEL" in path.read_text() for path in outputs):
                time.sleep(0.4)
                break
            time.sleep(0.1)
        else:
            return marker, {"type": "text", "text": "ORCHARD_BACKGROUND_FAILED"}, results
        answer = "ORCHARD_NESTED_DONE"
    elif marker == "CLAUDE_FIXTURE_AGENT_PARENT":
        if "Agent" not in names and "Task" not in names:
            tool = "Agent" if "Agent" in tools else "Task"
            return marker, tool_call(number, tool, {
                "description": "Orchard sentinel child", "name": "orchard_sentinel",
                "subagent_type": "Explore",
                "prompt": "CLAUDE_FIXTURE_AGENT_CHILD: Reply with ORCHARD_NATIVE_CHILD_SENTINEL.",
            }), results
        deadline = time.monotonic() + 25
        while not results[-1][1] and time.monotonic() < deadline:
            files = (root / "config" / "projects").glob("*/*/subagents/agent-*.jsonl")
            if any("ORCHARD_NATIVE_CHILD_SENTINEL" in path.read_text() for path in files):
                break
            time.sleep(0.1)
        else:
            return marker, {"type": "text", "text": "ORCHARD_AGENT_FAILED"}, results
        answer = "ORCHARD_AGENT_DONE"
    elif marker == "CLAUDE_FIXTURE_AGENT_CHILD":
        answer = "ORCHARD_NATIVE_CHILD_SENTINEL"
    elif marker == "CLAUDE_FIXTURE_INSPECT":
        if "Workflow" not in names:
            return marker, tool_call(number, "Workflow", {
                "scriptPath": str(project / "inspect-project.js"),
                "args": json.dumps({"repoPath": str(project)})}), results
        if results[-1][1]:
            print("Workflow fixture error:", results[-1][2][:2000], file=sys.stderr, flush=True)
        deadline = time.monotonic() + 20
        while not results[-1][1] and time.monotonic() < deadline:
            journals = (root / "config" / "projects").glob("*/*/subagents/workflows/*/journal.jsonl")
            if any(REPORT.splitlines()[0] in journal.read_text() for journal in journals):
                break
            time.sleep(0.1)
        else:
            return marker, {"type": "text", "text": "PROJECT_INSPECTION_FAILED"}, results
        answer = "PROJECT_INSPECTION_DONE"
    elif marker == "CLAUDE_FIXTURE_INSPECT_CHILD":
        reads = [result for result in results if result[0] == "Read"]
        if len(reads) < len(INSPECTION_FILES):
            name = tuple(INSPECTION_FILES)[len(reads)]
            return marker, tool_call(number, "Read", {"file_path": str(project / name)}), results
        for (_, error, content), expected in zip(reads, INSPECTION_FILES.values(), strict=True):
            assert not error and all(line in content for line in expected.splitlines() if line)
        answer = REPORT
    else:
        answer = marker
    return marker, {"type": "text", "text": answer}, results


def serve(root):
    serials = count(1)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def send_json(self, value, status=200):
            body = json.dumps(value).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            path = urlsplit(self.path).path
            document = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if path == "/v1/messages/count_tokens":
                self.send_json({"input_tokens": 30})
                return
            if path != "/v1/messages":
                self.send_json({"error": {"type": "not_found_error"}}, 404)
                return
            number = next(serials)
            tools = {tool["name"]: tool.get("input_schema") for tool in document.get("tools", [])
                     if "name" in tool}
            marker, block, results = reply(document, root, number, tools)
            turns = [match for message in document["messages"] if message["role"] == "user"
                     for content in message["content"] if isinstance(content, dict) and content["type"] == "text"
                     for match in re.findall(r"\bCLAUDE_FIXTURE_REWIND_[A-Z_]+\b", content["text"])]
            with (root / "requests.jsonl").open("a") as journal:
                print(json.dumps({"case": marker, "tool": block.get("name"), "text": block.get("text"),
                                  "results": [[name, error] for name, error, _ in results],
                                  "available": sorted(tools), "turns": turns}), file=journal)
            tool = block["type"] == "tool_use"
            initial = {**block, "input": {}} if tool else {**block, "text": ""}
            delta = ({"type": "input_json_delta", "partial_json": json.dumps(block["input"])}
                     if tool else {"type": "text_delta", "text": block["text"]})
            message = {"id": f"msg_fixture_{number}", "type": "message", "role": "assistant",
                       "model": document["model"], "content": [block],
                       "stop_reason": "tool_use" if tool else "end_turn",
                       "stop_sequence": None, "usage": {"input_tokens": 30, "output_tokens": 12}}
            if not document.get("stream"):
                self.send_json(message)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            events = [
                ("message_start", {"message": {**message, "content": [], "stop_reason": None,
                                               "usage": {**message["usage"], "output_tokens": 0}}}),
                ("content_block_start", {"index": 0, "content_block": initial}),
                ("content_block_delta", {"index": 0, "delta": delta}),
                ("content_block_stop", {"index": 0}),
                ("message_delta", {"delta": {"stop_reason": message["stop_reason"],
                                             "stop_sequence": None},
                                   "usage": {"output_tokens": 12}}),
                ("message_stop", {}),
            ]
            for event, fields in events:
                data = json.dumps({"type": event, **fields})
                self.wfile.write(f"event: {event}\ndata: {data}\n\n".encode())

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        print(server.server_port, flush=True)
        server.serve_forever()


if __name__ == "__main__":
    serve(Path(sys.argv[1]))
