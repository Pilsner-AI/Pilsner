#!/usr/bin/env python3
"""Real foreground daemon crash and recovery on synthetic Codex sessions."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time


STARTUP_TIMEOUT = 12
STATUS_TIMEOUT = 15
LOG_MARKERS = {"checkout_missing", "agents_recovered", "ready", "shutdown", "stopped"}


def eventually(read, accept, timeout=12):
    deadline = time.monotonic() + timeout
    while True:
        value = read()
        if accept(value):
            return value
        if time.monotonic() >= deadline:
            raise AssertionError(f"condition timed out, last value: {value!r}")
        time.sleep(.05)


@contextmanager
def cleanup_after(close, label):
    try:
        yield
    except BaseException:
        try:
            close()
        except Exception:
            print(f"cleanup failed: {label}", file=sys.stderr)
        raise
    else:
        close()


def reap_child(process):
    # Signal the owned child directly. The endpoint may still describe a prior daemon.
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                raise AssertionError("child still running after kill") from None
            raise AssertionError("child did not terminate within 10s") from None


class Fixture:
    def __init__(self, binary, root):
        self.home = root / "home"
        self.home.mkdir(mode=0o700)
        self.cwd = root / "project"
        self.cwd.mkdir()
        self.log = root / "provider.jsonl"
        self.native = root / "native.json"
        self.endpoint = self.home / "runtime" / "endpoint.json"
        self.command = [binary, "--home", str(self.home), "--json"]
        self.env = {k: v for k, v in os.environ.items() if k in {"PATH", "TMPDIR", "LANG", "SYSTEMROOT"}}
        self.env["HOME"] = str(self.home)
        config = {"listen": "127.0.0.1:0", "providers": {
            **{name: {"disabled": True, "probe": False} for name in
               ("claude", "copilot", "pi", "omp", "opencode")},
            "codex": {"command": sys.executable, "args": [
                "-B", str(Path(__file__).resolve().with_name("crash_provider.py")), str(root)],
                "probe": False},
        }}
        (self.home / "config.json").write_text(json.dumps(config))
        self.process = None
        self.crashed_pid = None
        self.launches = 0
        self.output = root / "daemon.log"

    def run(self, *args, fail=False):
        result = subprocess.run([*self.command, *args], env=self.env, capture_output=True,
                                timeout=15, text=True)
        if fail:
            assert result.returncode != 0, args
            return result.stderr
        assert result.returncode == 0, (args, result.stderr)
        return json.loads(result.stdout)

    def start(self):
        assert self.process is None
        self.launches += 1
        began = time.monotonic()
        observations = set()
        state = "not-checked"
        endpoint_elapsed = None

        def fail(reason):
            elapsed = time.monotonic() - began
            seen = ",".join(sorted(observations)) or "none"
            ready = f"{endpoint_elapsed:.2f}s" if endpoint_elapsed is not None else "no"
            child_exit = self.process.poll() if self.process is not None else None
            raise AssertionError(
                f"daemon startup failed: launch={self.launches} reason={reason} "
                f"elapsed={elapsed:.2f}s endpoint={state} observed={seen} "
                f"endpoint-ready={ready} child-exit={child_exit} log-markers={self.log_markers()}"
            ) from None

        try:
            with self.output.open("wb") as log:
                self.process = subprocess.Popen([*self.command, "daemon", "run"], env=self.env,
                                                stdout=log, stderr=log)
        except OSError as error:
            fail(f"launch-error(errno={error.errno})")

        deadline = time.monotonic() + STARTUP_TIMEOUT
        while True:
            if self.process.poll() is not None:
                fail("early-exit")
            state, info = self.endpoint_state()
            observations.add(state)
            if state == "current-pid":
                endpoint_elapsed = time.monotonic() - began
                break
            if time.monotonic() >= deadline:
                fail("endpoint-timeout")
            time.sleep(.05)

        try:
            status = subprocess.run([*self.command, "daemon", "status"], env=self.env,
                                    capture_output=True, timeout=STATUS_TIMEOUT)
        except subprocess.TimeoutExpired:
            fail("status-timeout")
        except OSError as error:
            fail(f"status-launch-error(errno={error.errno})")
        if status.returncode != 0:
            fail(f"status-exit(code={status.returncode})")
        try:
            ready = json.loads(status.stdout)
        except (UnicodeError, ValueError, RecursionError):
            fail("status-invalid-json")
        if not isinstance(ready, dict) or type(ready.get("pid")) is not int:
            fail("status-invalid-pid")
        if ready["pid"] != self.process.pid:
            fail("status-pid-mismatch")
        return info

    def endpoint_state(self):
        try:
            info = json.loads(self.endpoint.read_bytes())
        except FileNotFoundError:
            return "missing", None
        except (UnicodeError, ValueError, RecursionError):
            return "invalid", None
        except OSError:
            return "unreadable", None
        pid = info.get("pid") if isinstance(info, dict) else None
        if type(pid) is not int or pid <= 0:
            return "invalid", None
        if pid == self.process.pid:
            return "current-pid", info
        return ("crashed-pid" if pid == self.crashed_pid else "other-pid"), None

    def log_markers(self):
        try:
            with self.output.open("rb") as log:
                size = log.seek(0, os.SEEK_END)
                log.seek(max(0, size - 16 * 1024))
                tail = log.read(16 * 1024)
        except OSError:
            return "unavailable"
        markers = set()
        for line in tail.splitlines():
            try:
                entry = json.loads(line)
            except (UnicodeError, ValueError, RecursionError):
                continue
            marker = entry.get("event") if isinstance(entry, dict) else None
            if isinstance(marker, str) and marker in LOG_MARKERS:
                markers.add(marker)
        return ",".join(sorted(markers)) or ("unrecognized" if tail else "empty")

    def crash(self):
        process = self.process
        assert process.poll() is None
        assert json.loads(self.endpoint.read_text())["pid"] == process.pid
        assert self.run("daemon", "status")["pid"] == process.pid
        if sys.platform == "linux":
            args = Path(f"/proc/{process.pid}/cmdline").read_bytes().split(b"\0")
            assert args == [*(os.fsencode(arg) for arg in [*self.command, "daemon", "run"]), b""]
        process.kill()  # A verified child with this fixture's own endpoint.
        assert process.wait(timeout=10) == -signal.SIGKILL
        self.crashed_pid = process.pid
        self.process = None

    def close(self):
        if self.process is None:
            return
        process, self.process = self.process, None
        reap_child(process)

    def calls(self):
        if not self.log.exists():
            return []
        text = self.log.read_text()
        return [json.loads(line) for line in text.splitlines() if line]


def turn_crash(host):
    original = host.start()
    workspace = host.run("workspace", "create", str(host.cwd))["id"]
    held = "hold during crash"
    queued = "recover explicitly"
    agent = host.run("run", "--workspace", workspace, "--no-wait", held)["id"]
    events = lambda: host.run("logs", agent)
    eventually(events, lambda rows: any(row["data"].get("text") == "durable partial reply" for row in rows))
    receipt_args = ("--key", "crash-queued-receipt", "send", agent, queued)
    receipt = host.run(*receipt_args)
    before = host.run("queue", "list", agent)
    diagnostics = host.run("daemon", "diagnostics")
    assert diagnostics["storage"]["prompts"]["pending"] == 1
    assert diagnostics["storage"]["prompts"]["started"] == 1
    assert diagnostics["runtime"]["agentWorkers"] == 1
    assert diagnostics["runtime"]["connections"] >= 1
    assert diagnostics["runtime"]["databaseQueue"]["capacity"] > 0
    for secret in [held, queued, agent, "synthetic-crash-thread", str(host.home)]:
        assert secret not in json.dumps(diagnostics)
    assert [(row["id"], row["held"], row["prompt"]) for row in before if not row.get("dispatching")] == [
        (receipt["messageId"], False, queued)
    ], before

    host.crash()
    restarted = host.start()
    assert restarted["serverId"] == original["serverId"] and restarted["pid"] != original["pid"]
    restored = events()
    assert any(row["data"].get("text") == "durable partial reply" for row in restored), restored
    assert sum(row["kind"] == "interrupted" for row in restored) == 1
    assert [row["data"]["text"] for row in restored if row["kind"] == "user_message"] == [held]
    assert host.run("agent", "inspect", agent)["sessionId"] == "synthetic-crash-thread"

    pending = lambda: host.run("queue", "list", agent)
    recovered = host.run("daemon", "diagnostics")
    assert recovered["storage"]["prompts"]["held"] == 1
    assert recovered["storage"]["prompts"]["started"] == 0
    assert recovered["runtime"]["agentWorkers"] == 0
    assert [(row["id"], row["held"]) for row in pending()] == [(receipt["messageId"], True)]
    retry = host.run(*receipt_args)
    assert retry["messageId"] == receipt["messageId"]
    assert [(row["id"], row["held"]) for row in pending()] == [(receipt["messageId"], True)]
    # Leave the restarted host running briefly after the receipt replay; no work may dispatch.
    deadline = time.monotonic() + 1
    while time.monotonic() < deadline:
        assert [row["prompt"] for row in host.calls() if row["method"] == "turn/start"] == [held]
        time.sleep(.05)

    host.run("queue", "promote", agent, receipt["messageId"])
    assert host.run("wait", agent)["status"] == "idle"
    assert not pending()
    assert [row["data"]["text"] for row in events() if row["kind"] == "user_message"] == [held, queued]
    assert [row["prompt"] for row in host.calls() if row["method"] == "turn/start"] == [held, queued]
    assert any(row["method"] == "thread/resume" for row in host.calls())
    print("PASS: killed the daemon mid-turn; history persisted, retry stayed held, and explicit promotion resumed once.")


def rewind_crash(host):
    original = host.start()
    workspace = host.run("workspace", "create", str(host.cwd))["id"]
    created = host.run("run", "--workspace", workspace, "keep native prefix")
    agent = created["id"]
    host.run("send", agent, "keep native suffix")
    host.run("wait", agent)
    before = host.run("logs", agent)
    prompts = [row for row in before if row["kind"] == "user_message"]
    assert len(prompts) == 2
    params = json.dumps({"id": agent, "mode": "conversation", "messageId": f"prompt:{prompts[1]['seq']}"})
    invocation = [*host.command, "--key", "unknown-rewind", "rpc", "agent.rewind", params]

    request = subprocess.Popen(invocation, env=host.env, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL)
    with cleanup_after(lambda: reap_child(request), "rewind request"):
        eventually(host.calls, lambda calls: any(row["method"] == "thread/fork" for row in calls))
        assert request.poll() is None
        assert host.run("daemon", "diagnostics")["storage"]["rewinds"] == {"pending": 1, "needsReview": 0}
        host.crash()
        assert request.wait(timeout=10) != 0

    restarted = host.start()
    assert restarted["serverId"] == original["serverId"]
    status_params = json.dumps({"id": agent})
    status = host.run("rpc", "agent.rewind.status", status_params)
    assert status["needsReview"] and status["requestId"] == "unknown-rewind", status
    assert host.run("daemon", "diagnostics")["storage"]["rewinds"] == {"pending": 0, "needsReview": 1}
    assert host.run("logs", agent) == before
    assert host.run("agent", "inspect", agent)["sessionId"] == "synthetic-crash-thread"
    blocked = host.run("send", agent, "blocked recovery", fail=True)
    assert "reconcile the pending conversation rewind" in blocked, blocked
    retry = host.run("--key", "unknown-rewind", "rpc", "agent.rewind", params, fail=True)
    assert "previous rewind was unknown" in retry, retry
    assert not host.run("queue", "list", agent)
    assert sum(row["method"] == "thread/fork" for row in host.calls()) == 1
    original_threads = json.loads(host.native.read_text())
    assert original_threads["synthetic-crash-thread"] == original_threads["unconfirmed-fork"]

    host.run("rpc", "agent.rewind.keep-original", json.dumps({
        "id": agent, "requestId": status["requestId"],
    }))
    assert not host.run("rpc", "agent.rewind.status", status_params)["needsReview"]
    assert host.run("daemon", "diagnostics")["storage"]["rewinds"] == {"pending": 0, "needsReview": 0}
    host.run("send", agent, "continue original thread")
    host.run("wait", agent)
    assert [row["data"]["text"] for row in host.run("logs", agent) if row["kind"] == "user_message"] == [
        "keep native prefix", "keep native suffix", "continue original thread"
    ]
    assert sum(row["method"] == "thread/fork" for row in host.calls()) == 1
    print("PASS: killed the daemon during an unconfirmed rewind; no suffix retired, and explicit keep-original reopened the thread.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("run the crash journey with Python assertions enabled")
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_absolute():
        raise SystemExit("usage: python3 -B tests/crash_journey.py /absolute/path/to/pilsner")
    binary = Path(sys.argv[1]).resolve()
    for scenario in [turn_crash, rewind_crash]:
        with tempfile.TemporaryDirectory(prefix="pilsner-crash-") as directory:
            host = Fixture(binary, Path(directory).resolve())
            with cleanup_after(host.close, scenario.__name__):
                try:
                    scenario(host)
                except Exception:
                    print(f"{scenario.__name__}: daemon log markers={host.log_markers()}",
                          file=sys.stderr)
                    raise
