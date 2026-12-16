"""Controlled PTY child; report real terminal activity without exporting its token."""

import http.client
import json
import os
from pathlib import Path
import select
import sys
import tty
from urllib.parse import urlsplit


control = Path(sys.argv[1])
assert sys.stdin.isatty() and sys.stdout.isatty()
tty.setraw(sys.stdin.fileno())
for suffix in ("TERMINAL_ID", "ACTIVITY_TOKEN", "TERMINAL_ACTIVITY_URL"):
    value = os.environ.get("PILSNER_" + suffix)
    if not value or value != os.environ.get("PASEO_" + suffix):
        raise RuntimeError("Missing or mismatched fixture terminal environment: " + suffix)
terminal_id = os.environ["PILSNER_TERMINAL_ID"]
token = os.environ["PILSNER_ACTIVITY_TOKEN"]
url = urlsplit(os.environ["PILSNER_TERMINAL_ACTIVITY_URL"])
if (
    url.scheme != "http"
    or url.hostname not in ("127.0.0.1", "::1")
    or not url.port
    or url.path != "/api/terminal-activity"
    or any((url.username, url.password, url.query, url.fragment))
):
    raise RuntimeError("Unexpected terminal activity endpoint")


def write(name, value):
    temporary = control / (name + ".tmp")
    temporary.write_text(json.dumps(value), encoding="utf-8")
    temporary.replace(control / name)


def report(command):
    body = json.dumps({
        "terminalId": command.get("terminalId", terminal_id),
        "token": token if command.get("token") != "wrong" else "fixture-wrong-token",
        "state": command["state"],
    })
    connection = http.client.HTTPConnection(url.hostname, url.port, timeout=4)
    try:
        connection.request("POST", url.path, body=body, headers={"Content-Type": "application/json"})
        response = connection.getresponse()
        response.read()
        return response.status
    finally:
        connection.close()


write("ready", {"terminalId": terminal_id})
index = 0
while True:
    command_path = control / ("request-" + str(index))
    if command_path.exists():
        command = json.loads(command_path.read_text(encoding="utf-8"))
        write("response-" + str(index), {"status": report(command)})
        index += 1
    if select.select([sys.stdin], [], [], 0.02)[0]:
        if not os.read(sys.stdin.fileno(), 4096):
            break
