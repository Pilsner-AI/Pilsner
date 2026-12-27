#!/usr/bin/env python3
"""Deterministic Responses service for a real, disposable Codex app-server."""

import json
import re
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
            serial = next(requests)
            with (root / "requests.jsonl").open("a") as journal:
                print(json.dumps({"marker": marker, "turns": [
                    m.group() for text in users
                    for m in re.finditer(r"CODEX_FIXTURE_[A-Z_]+", text)
                ]}), file=journal)
            answer = {"type": "output_text", "text": marker, "annotations": []}
            item = {"id": f"msg_{serial}", "type": "message", "role": "assistant",
                    "status": "completed", "content": [answer]}
            response = {"id": f"resp_{serial}", "object": "response",
                        "model": document.get("model"), "created_at": 1,
                        "status": "completed", "output": [item],
                        "usage": {"input_tokens": 10, "output_tokens": 3, "total_tokens": 13,
                                  "input_tokens_details": {"cached_tokens": 0},
                                  "output_tokens_details": {"reasoning_tokens": 0}}}
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            events = [
                ("response.created", {"response": {**response, "output": [], "status": "in_progress"}}),
                ("response.output_item.added", {"output_index": 0,
                    "item": {**item, "content": [], "status": "in_progress"}}),
                ("response.output_text.delta", {"output_index": 0, "content_index": 0,
                    "item_id": item["id"], "delta": marker}),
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
