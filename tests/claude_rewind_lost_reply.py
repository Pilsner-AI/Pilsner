#!/usr/bin/python3
"""Run the fixture's vendor CLI but lose one acknowledged file restore reply."""

import json
import os
import subprocess
import sys
import threading


with subprocess.Popen([os.environ["PILSNER_FIXTURE_CLAUDE"], *sys.argv[1:]],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as vendor:
    def input_frames():
        try:
            for line in sys.stdin:
                vendor.stdin.write(line)
                vendor.stdin.flush()
        except BrokenPipeError:
            pass
        finally:
            vendor.stdin.close()

    threading.Thread(target=input_frames, daemon=True).start()
    for line in vendor.stdout:
        frame = json.loads(line)
        response = frame.get("response", {})
        if (frame.get("type") == "control_response" and response.get("request_id") == "restore"
                and response.get("response", {}).get("canRewind") is True):
            vendor.terminate()
            break
        print(line, end="", flush=True)
