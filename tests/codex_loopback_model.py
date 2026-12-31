#!/usr/bin/env python3
"""Deterministic Responses service for a real, disposable Codex app-server."""

import json
import re
import shlex
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import count
from pathlib import Path
import sys


def mcp_journey(document, request):
    paths = json.loads(request.split("CODEX_FIXTURE_MCP ", 1)[1])
    output = {}
    for entry in document["input"]:
        call = entry.get("call_id", "")
        if entry.get("type") != "function_call_output" or not call.startswith("call_fixture_mcp_"):
            continue
        value = entry.get("output")
        if isinstance(value, list):
            value = "\n".join(part.get("text", "") for part in value if isinstance(part, dict))
        if isinstance(value, str) and value.startswith("Wall time:") and "\nOutput:\n" in value:
            value = value.split("\nOutput:\n", 1)[1]
        try:
            value = json.loads(value)
            if isinstance(value, dict) and "content" in value:
                value = value.get("structuredContent") or json.loads(value["content"][0]["text"])
        except (TypeError, ValueError, IndexError, KeyError):
            pass
        output[int(call.rsplit("_", 1)[1])] = value

    def identifier(step, *fields):
        item = output.get(step, {})
        if not isinstance(item, dict):
            raise ValueError(f"Step {step} returned no usable result: {str(item)[:350]}")
        item = item.get("schedule", item)
        return next(item[field] for field in fields if field in item)

    greeting = "Say hello back."
    provider = "codex/fixture-model"
    timing = {"prompt": greeting, "cron": "0 0 1 1 *", "timezone": "Europe/Berlin",
              "maxRuns": 1, "expiresIn": "1h"}
    steps = [
        ("create_workspace", lambda: {"isolation": "local", "path": paths["child"],
                                      "title": "Presentation QA workspace"}),
        ("create_agent", lambda: {"provider": provider, "title": "Greeting child",
                                 "initialPrompt": greeting, "notifyOnFinish": False}),
        ("create_schedule", lambda: {**timing, "name": "Greeting schedule", "provider": provider,
                                     "cwd": paths["launch"]}),
        ("delete_schedule", lambda: {"id": identifier(2, "id", "scheduleId")}),
        ("create_heartbeat", lambda: {**timing, "name": "Greeting heartbeat"}),
        ("delete_heartbeat", lambda: {"id": identifier(4, "id", "scheduleId", "heartbeatId")}),
        ("send_agent_prompt", lambda: {"agentId": identifier(1, "agentId"), "prompt": greeting,
                                       "activeTurnBehavior": "queue", "notifyOnFinish": False}),
        ("create_agent", lambda: {"provider": provider, "title": "Out of scope child",
                                 "workspaceId": identifier(0, "workspaceId"),
                                 "initialPrompt": greeting, "notifyOnFinish": False}),
        ("archive_workspace", lambda: {"workspaceId": identifier(0, "workspaceId")}),
    ]
    step = next((i for i in range(len(steps)) if i not in output), len(steps))
    if step == len(steps):
        if any(not isinstance(output[i], str) or "local Pilsner command failed" not in output[i]
               for i in (7, 8)):
            raise ValueError(f"Unexpected scope results: {str(output[7])[:225]} / {str(output[8])[:225]}")
        return None
    name, args = steps[step]
    namespace = None
    tool = None
    for spec in document.get("tools", []):
        if spec.get("type") == "function" and spec.get("name") == f"mcp__pilsner__{name}":
            tool = spec["name"]
            break
        if spec.get("type") == "namespace" and spec.get("name") in ("pilsner", "mcp__pilsner"):
            tool = next((entry["name"] for entry in spec.get("tools", []) if entry.get("name") == name), None)
            if tool:
                namespace = spec["name"]
                break
    if not tool:
        raise ValueError(f"Missing native tool {name}; observed " + str([
            (entry.get("type"), entry.get("name")) for entry in document.get("tools", [])
        ]))
    return tool, args(), f"call_fixture_mcp_{step}", namespace


def serve(root):
    requests = count(1)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            if self.path != "/v1/responses":
                self.send_error(404)
                return
            document = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            users = [
                part["text"]
                for item in document["input"]
                if item.get("role") == "user"
                for part in item["content"]
                if part.get("type") == "input_text"
            ]
            marker = next(
                (m.group() for text in reversed(users)
                 if (m := re.search(r"CODEX_FIXTURE_[A-Z_]+", text))),
                "CODEX_FIXTURE_UNEXPECTED",
            )
            last_user = users[-1] if users else ""
            if marker == "CODEX_FIXTURE_PLAN_BOUNDARY":
                marker = ("<proposed_plan>\n"
                          "1. Inspect genuine plan boundary.\n"
                          "2. Implement genuine plan boundary.\n"
                          "3. Verify genuine plan boundary.\n</proposed_plan>")
            elif "Produce a concise implementation plan with exactly these steps:" in last_user:
                marker = ("<proposed_plan>\n"
                          "1. Inspect permission steering in the fixture checkout.\n"
                          "2. Implement permission steering.\n"
                          "3. Verify permission steering.\n</proposed_plan>")
            elif "CODEX_STEER_RECEIVED" in last_user:
                marker = "CODEX_STEER_RECEIVED"
            serial = next(requests)
            turn_ids = [
                m.group() for text in users
                for m in re.finditer(r"CODEX_FIXTURE_[A-Z_]+", text)
            ]
            answer = {"type": "output_text", "text": marker, "annotations": []}
            item = {"id": f"msg_{serial}", "type": "message", "role": "assistant",
                    "status": "completed", "content": [answer]}
            tool_name = None
            call_id = "call_fixture_local_write"
            tool_output = any(
                entry.get("call_id") == call_id
                and entry.get("type") in ("function_call_output", "custom_tool_call_output")
                for entry in document["input"]
            )
            if last_user.startswith("CODEX_FIXTURE_MCP "):
                try:
                    action = mcp_journey(document, last_user)
                except (ValueError, KeyError, StopIteration) as error:
                    print(f"MCP fixture: {error}", file=sys.stderr, flush=True)
                    marker = "TOOL_CALL_QA_FAILED"
                    item["content"][0]["text"] = marker
                    action = None
                else:
                    marker = "TOOL_CALL_QA_DONE"
                    item["content"][0]["text"] = marker
                if action:
                    tool_name, arguments, call_id, namespace = action
                    item = {"id": f"fc_{serial}", "type": "function_call", "status": "completed",
                            "name": tool_name, "call_id": call_id, "arguments": json.dumps(arguments)}
                    if namespace:
                        item["namespace"] = namespace
            durations = {
                "CODEX_FIXTURE_BG_SINGLE": [120],
                "CODEX_FIXTURE_BG_PAIR": [180, 181],
            }.get(marker)
            if durations:
                outputs = {
                    entry.get("call_id"): str(entry.get("output"))
                    for entry in document["input"]
                    if entry.get("type") == "function_call_output"
                }
                index = next((i for i, _ in enumerate(durations)
                              if f"call_fixture_background_{i}" not in outputs), len(durations))
                if index < len(durations):
                    tool_name = "exec_command"
                    if not any(tool.get("name") == tool_name for tool in document.get("tools", [])):
                        self.send_error(400, "Fixture requires native exec_command")
                        return
                    call_id = f"call_fixture_background_{index}"
                    item = {"id": f"fc_{serial}", "type": "function_call", "status": "completed",
                            "name": tool_name, "call_id": call_id,
                            "arguments": json.dumps({"cmd": f"sleep {durations[index]}", "yield_time_ms": 1000})}
                else:
                    running = all("Process running with session ID" in outputs[f"call_fixture_background_{i}"]
                                  for i in range(len(durations)))
                    marker = "SPAWNED" if running else "BACKGROUND_TOOL_FAILED"
                    item["content"][0]["text"] = marker
            elif marker == "CODEX_FIXTURE_BG_HELLO":
                marker = "HELLO"
                item["content"][0]["text"] = marker
            if marker == "CODEX_FIXTURE_DISCARD" and not tool_output:
                tools = {tool.get("name"): tool.get("type") for tool in document.get("tools", [])}
                path = root / "Codex lifecycle fixture" / "tracked.txt"
                command = f"printf '%s\\n' 'native Codex file write' > {shlex.quote(str(path))}"
                if tools.get("exec_command") == "function":
                    tool_name = "exec_command"
                    arguments = {"cmd": command}
                elif tools.get("shell_command") == "function":
                    tool_name = "shell_command"
                    arguments = {"command": command}
                else:
                    self.send_error(400, "Fixture requires a native shell tool")
                    return
                item = {"id": f"fc_{serial}", "type": "function_call", "status": "completed",
                        "name": tool_name, "call_id": call_id, "arguments": json.dumps(arguments)}
            with (root / "requests.jsonl").open("a") as journal:
                print(json.dumps({"marker": marker, "turns": turn_ids, "model": document.get("model"),
                                  "tool": tool_name, "toolOutput": tool_output}), file=journal)
            response = {"id": f"resp_{serial}", "object": "response",
                        "model": document.get("model"), "created_at": 1,
                        "status": "completed", "output": [item],
                        "usage": {"input_tokens": 10, "output_tokens": 3, "total_tokens": 13,
                                  "input_tokens_details": {"cached_tokens": 0},
                                  "output_tokens_details": {"reasoning_tokens": 0}}}
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            initial_item = {**item, "status": "in_progress"}
            if tool_name:
                initial_item["arguments"] = ""
                delta = ("response.function_call_arguments.delta", {"output_index": 0,
                    "item_id": item["id"], "delta": item["arguments"]})
            else:
                initial_item["content"] = []
                delta = ("response.output_text.delta", {"output_index": 0, "content_index": 0,
                    "item_id": item["id"], "delta": marker})
            events = [
                ("response.created", {"response": {**response, "output": [], "status": "in_progress"}}),
                ("response.output_item.added", {"output_index": 0,
                    "item": initial_item}),
                delta,
                ("response.output_item.done", {"output_index": 0, "item": item}),
                ("response.completed", {"response": response}),
            ]
            for number, (event, fields) in enumerate(events):
                data = json.dumps({"type": event, "sequence_number": number, **fields})
                self.wfile.write(f"event: {event}\ndata: {data}\n\n".encode())
            self.wfile.flush()

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        print(server.server_port, flush=True)
        server.serve_forever()


if __name__ == "__main__":
    serve(Path(sys.argv[1]))
