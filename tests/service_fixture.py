"""A local-only service that can close its listener without exiting."""
import http.server
import json
import os
from pathlib import Path
import sys
import time


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        response = self.server.fixture_body
        self.send_response(200)
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)

    def log_message(self, *args):
        pass


def main():
    directory = Path(sys.argv[1])
    token = sys.argv[2]
    assert os.environ["HOST"] == "127.0.0.1"
    port = int(os.environ["PORT"])
    assert os.environ["PILSNER_PORT"] == str(port)
    assert os.environ["PILSNER_SERVICE_WEB_PORT"] == str(port)
    desired = directory / "desired"
    status = directory / "observed"
    listener = None
    previous = None
    deadline = time.monotonic() + 120
    try:
        while time.monotonic() < deadline:
            action = desired.read_text().strip()
            if action == "exit":
                return 7
            if action != previous:
                if action == "listen":
                    listener = http.server.HTTPServer(("127.0.0.1", port), Handler)
                    listener.timeout = .05
                    listener.fixture_body = token.encode("ascii")
                elif action == "pause":
                    listener.server_close()
                    listener = None
                else:
                    raise ValueError(f"unexpected fixture action: {action!r}")
                draft = status.with_suffix(".tmp")
                draft.write_text(json.dumps({"state": action, "pid": os.getpid(), "port": port}))
                draft.replace(status)
                print(f"fixture {action} {port}", flush=True)
                previous = action
            if listener is not None:
                listener.handle_request()
            else:
                time.sleep(.05)
        return 8
    finally:
        if listener is not None:
            listener.server_close()


if __name__ == "__main__":
    sys.exit(main())
