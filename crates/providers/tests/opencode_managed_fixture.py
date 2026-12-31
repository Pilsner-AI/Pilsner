#!/usr/bin/env python3
import base64
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import sys
import time
from urllib.error import HTTPError
from urllib.request import Request, ProxyHandler, build_opener

args = sys.argv[1:]
scenario = os.environ["FIXTURE_SCENARIO"]
secret = os.environ["FIXTURE_PASSWORD"]
owner = os.environ["FIXTURE_OWNER"]
job = os.environ["FIXTURE_JOB"]
auth = "Basic " + base64.b64encode(("opencode:" + secret).encode()).decode()
roster = f"/api/experimental/job?sessionID={owner}&kind=shell&status=running"
cancel = f"/api/experimental/job/{job}/cancel?quiet=true"

def log(name, line):
    with Path(name).open("a") as file:
        file.write(line + "\n")

def frame(kind, *, session=owner, **fields):
    print(json.dumps({"type": kind, "sessionID": session, **fields}), flush=True)

def part(kind, *, session=owner, **fields):
    frame(kind, part={"sessionID": session, **fields})

def wait_for(name):
    end = time.monotonic() + 20
    while not Path(name).exists() and time.monotonic() < end:
        time.sleep(0.01)
    assert Path(name).exists(), name

if args == ["--version"]:
    print("opencode v2.7.0")
elif args == ["serve", "--hostname", "127.0.0.1", "--port", "0"]:
    assert "OPENCODE_SERVER_PASSWORD" not in os.environ
    assert "OPENCODE_SERVER_USERNAME" not in os.environ
    Path("service.pid").write_text(str(os.getpid()))
    scoped_lists = 0
    stopped = False

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def response(self, value, status=200):
            data = json.dumps(value).encode()
            self.send_response(status)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            global scoped_lists
            assert self.headers["Authorization"] == auth
            if self.path == "/api/experimental/job":
                self.response({"data": []})
            elif self.path == f"/api/session/{owner}":
                self.response({"data": {"id": owner, "location": {"directory": os.getcwd()}}})
            else:
                assert self.path == roster, self.path
                scoped_lists += 1
                if scenario == "poll" and scoped_lists == 2:
                    self.response({}, 503)
                    Path("poll-failed").touch()
                    return
                if scenario == "poll" and scoped_lists == 3:
                    Path("poll-retried").touch()
                rows = [] if stopped else [{
                    "id": job, "shellID": job, "sessionID": owner, "kind": "shell",
                    "status": "running", "command": "fixture command",
                }]
                self.response({"data": rows})

        def do_POST(self):
            global stopped
            assert self.headers["Authorization"] == auth
            assert self.path == cancel and not stopped, self.path
            if scenario in ("cancel", "fail"):
                # Make terminal-before-cleanup failures observable even on a loaded runner.
                time.sleep(0.3)
            stopped = True
            log("stops", job)
            self.response({"data": {}})

    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        print(f"server listening on http://127.0.0.1:{server.server_port}", flush=True)
        print(f"server password {secret}", flush=True)
        server.timeout = 0.1
        end = time.monotonic() + 22
        while time.monotonic() < end:
            server.handle_request()
else:
    assert args[0] == "--server" and args[1].startswith("http://127.0.0.1:"), args
    assert os.environ["OPENCODE_SERVER_USERNAME"] == "opencode"
    assert os.environ["OPENCODE_SERVER_PASSWORD"] == secret
    assert os.environ["PWD"] == os.getcwd()
    if args[2] == "api":
        method, path = args[3:]
        request = Request(args[1] + path, method=method, headers={"Authorization": auth})
        try:
            with build_opener(ProxyHandler({})).open(request, timeout=4) as result:
                sys.stdout.buffer.write(result.read())
        except HTTPError:
            sys.exit(1)
    else:
        assert args[2:-1] == ["run", "--format", "json", "--session", owner, "--"], args
        prompt = args[-1]
        assert prompt in ("first", "followup"), args
        Path(prompt + ".pid").write_text(str(os.getpid()))
        log("turns", prompt)
        if prompt == "followup":
            part("text", text="followup reply", time={"end": 2})
        elif scenario == "redact":
            part("step_start")
            frame("text", session="ses_foreign_fixture",
                  part={"sessionID": "ses_foreign_fixture", "text": "FOREIGN_PAYLOAD"})
            part("tool_use", session="ses_foreign_fixture", tool="fixture",
                 state={"status": "completed", "output": "FOREIGN_PAYLOAD"})
            part("tool_use", tool="fixture", state={"status": "completed",
                 "metadata": {"notice": f"owned tool output {secret} {auth}"}})
            part("text", text=f"owned reply {secret} {auth}")
            frame("error", error={"message": f"owned failure {secret} {auth}"})
        else:
            part("step_start")
            part("tool_use", tool="shell", state={"status": "completed", "metadata": {
                "metadata": {"status": "running", "shellID": job},
            }})
            part("text", text="ready", time={"end": 2})
            if scenario == "poll":
                part("step_finish", id="prt_done", reason="stop", cost=0)
                frame("background_wait")
            elif scenario == "fail":
                wait_for("fail")
                frame("error", error={"message": "synthetic native error"})
            time.sleep(20)
