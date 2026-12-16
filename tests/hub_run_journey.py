#!/usr/bin/env python3
"""Exercise Hub run prompts and dispatch receipts through a real Linux PTY."""
import json
import os
from pathlib import Path
import re
import secrets
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request

from hub_init_journey import terminal
from hub_login_journey import (
    ORGANIZATION, NoRedirect, await_stderr_line, check_no_secrets, child,
    json_payload, remaining, request,
)

TRIGGER = b"Trigger: "
STAGE = b"stage: "


def main(binary, root):
    deadline = time.monotonic() + 85
    home = root / "host"
    home.mkdir(mode=0o700)
    env = {"HOME": str(root), "PATH": os.defpath, "TMPDIR": str(root), "LANG": "C.UTF-8"}
    database = root / "hub.sqlite"
    bootstrap = secrets.token_hex(32)
    credentials = [bootstrap]
    argv = [binary, "--home", home]
    hub = binary.with_name("pilsner-hub")
    assert hub.is_file(), "Missing sibling Hub binary"

    with child(
        [hub, "--database", database, "--bind", "127.0.0.1:0"],
        root, {**env, "PILSNER_HUB_BOOTSTRAP_TOKEN": bootstrap}, credentials,
    ) as service:
        ready = await_stderr_line(service, deadline)
        check_no_secrets(ready, credentials)
        address = re.fullmatch(rb"Pilsner Hub listening on (127\.0\.0\.1:[0-9]+)", ready.strip())
        assert address, "Hub did not announce a loopback address"
        origin = "http://" + address[1].decode("ascii")
        org = f"/v1/organizations/{ORGANIZATION}"
        request(origin, "/v1/organizations", bootstrap, {
            "id": ORGANIZATION, "title": "Run fixture",
        }, deadline, expected=201)

        def issue(scopes):
            token = request(origin, org + "/keys", bootstrap, {"scopes": scopes},
                            deadline, expected=201)["token"]
            credentials.append(token)
            return token

        combined = issue(["configure", "runs:dispatch"])
        dispatch = issue(["runs:dispatch"])
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

        def install(name, event="manual.run", extra="", version=0):
            prompt = "'${{paseo.inputs.stage}}|${{paseo.prompt}}'" if name == "alpha" else "Fixture"
            authored = (f"name: {name}\n{extra}on:\n  {event}: {{}}\n"
                        "run:\n  target: { workspace: fixture }\n  agent: { provider: fixture }\n"
                        f"  prompt: {prompt}\n")
            req = urllib.request.Request(origin + org + "/triggers/" + name, method="PUT",
                                         data=authored.encode(), headers={
                "Authorization": "Bearer " + bootstrap, "If-Match": str(version),
                "Content-Type": "application/yaml",
            })
            with opener.open(req, timeout=remaining(deadline, 5)) as response:
                assert response.status == 200

        install("zulu")
        stage = "inputs:\n  stage: {type: string, required: true, choices: [test, prod]}\n"
        install("alpha", extra=stage)
        install("disabled", extra="enabled: false\n")
        install("hook-only", event="webhook.received")

        def settings(key):
            return {**env, "PILSNER_HUB_URL": origin, "PILSNER_HUB_API_KEY": key}

        def tty(*args, answers=(), prefix=(), success=True, key=combined, promptless=False):
            status, output = terminal(
                [*argv, *prefix, "hub", "run", *args], root, settings(key), credentials,
                deadline, answers,
            )
            assert (status == 0) == success, "Unexpected terminal Hub run result"
            if promptless:
                assert TRIGGER not in output and STAGE not in output, "Unexpected terminal prompt"
            return output

        def pipe(*args, success=True, key=combined, prefix=("--json",)):
            result = subprocess.run(
                [*argv, *prefix, "hub", "run", *args], cwd=root, env=settings(key),
                stdin=subprocess.DEVNULL, capture_output=True, timeout=remaining(deadline, 15),
            )
            output = result.stdout + result.stderr
            check_no_secrets(output, credentials)
            assert (result.returncode == 0) == success, "Unexpected noninteractive Hub run result"
            assert TRIGGER not in output and STAGE not in output, "Piped Hub run asked a question"
            return json_payload(result.stdout) if success else None

        def dispatch_rows():
            with sqlite3.connect(database) as db:
                return db.execute(
                    "SELECT t.id,r.id,r.trigger_name,r.prompt FROM receipts t "
                    "LEFT JOIN runs r ON r.org=t.org AND r.receipt=t.id WHERE t.org=?",
                    (ORGANIZATION,),
                ).fetchall()

        assert dispatch_rows() == []
        pipe(success=False)
        pipe(prefix=(), success=False)
        for flag in ("--quiet", "--json"):
            tty(prefix=(flag,), success=False, promptless=True)
        tty(answers=((TRIGGER, b"q"),), success=False)
        tty("alpha", answers=((STAGE, b"q"),), success=False)
        tty(key=dispatch, success=False, promptless=True)
        assert dispatch_rows() == [], "Refused or cancelled commands submitted a delivery"

        def change_during_question():
            install("alpha", extra=stage + "  note: {type: string}\n", version=1)
            return b"2"

        changed = tty("alpha", answers=((STAGE, change_during_question),), success=False)
        assert b"expected version" in changed
        assert dispatch_rows() == [], "An edited trigger ran with answers from an earlier revision"

        menu = tty("--delivery-key", "interactive", answers=((TRIGGER, b"1"), (STAGE, b"2")))
        assert menu.find(b"alpha") < menu.find(b"zulu") and b"alpha" in menu and b"zulu" in menu
        assert b"disabled" not in menu and b"hook-only" not in menu
        rows = dispatch_rows()
        assert len(rows) == 1 and rows[0][2:] == ("alpha", "prod|stage=prod")
        replay = pipe("alpha", "--input", "stage=prod", "--delivery-key", "interactive")
        assert (replay["providerEventReceiptId"], replay["triggerRunId"]) == rows[0][:2]
        tty("alpha", "stage=prod", "--delivery-key", "interactive", promptless=True)
        assert dispatch_rows() == rows

        # The prompt and named flag bypass the questionnaire, including for a
        # key that may dispatch but cannot read trigger definitions.
        named = ("alpha", "review this", "--input", "stage=test", "--delivery-key", "explicit")
        tty(*named, key=dispatch, promptless=True)
        receipt = pipe(*named, key=dispatch)
        added = [row for row in dispatch_rows() if row not in rows]
        assert added == [(receipt["providerEventReceiptId"], receipt["triggerRunId"],
                          "alpha", "test|stage=test review this")]
        assert receipt["workflowStatus"] == "running"
        assert receipt["configuredTriggerName"] == "alpha"

        # Submitted invalid inputs have durable rejections. Cancellation above
        # must not submit anything at all, including a rejected attempt.
        pipe("alpha", "--delivery-key", "missing", success=False)
        pipe("alpha", "--delivery-key", "missing", success=False)
        pipe("alpha", "--input", "stage=unknown", success=False)
        tty("alpha", prefix=("--quiet",), success=False, promptless=True)
        with sqlite3.connect(database) as db:
            totals = dict(db.execute(
                "SELECT state, count(*) FROM runs WHERE org=? GROUP BY state", (ORGANIZATION,),
            ))
        assert totals == {"queued": 2, "rejected": 3}, "Invalid inputs must never queue a job"
        assert not (home / "runtime/endpoint.json").exists(), "Hub run started a local daemon"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="pilsner-hub-run-") as temp:
        main(Path(sys.argv[1]).resolve(strict=True), Path(temp).resolve())
    print("PASS: Hub run terminal selection, inputs, cancellation, and receipt replay")
