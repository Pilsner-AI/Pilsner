#!/usr/bin/env python3
"""Deterministic Responses service for a real, disposable Codex app-server."""

import json
import re
import shlex
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import count
from pathlib import Path
import sys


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
            if "Produce a concise implementation plan with exactly these steps:" in last_user:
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
