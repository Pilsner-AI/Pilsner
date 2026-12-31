"""Own the exact foreground daemon used by one disposable MCP journey."""
import json
import subprocess
import time


class FixtureHost:
    def __init__(self, binary, home, env, *, run_args=(), start_new_session=False):
        self.argv = [binary, "--home", home]
        self.run_args = run_args
        self.start_new_session = start_new_session
        self.env = {"TOKIO_WORKER_THREADS": "2", **env}
        self.endpoint = home / "runtime/endpoint.json"
        self.log = home / "fixture.log"
        self.child = None
        self.crashed_pid = None

    def __enter__(self):
        return self

    def __exit__(self, kind, error, traceback):
        try:
            self.stop()
        except Exception as cleanup:
            if error is None:
                raise
            if hasattr(error, "add_note"):
                error.add_note(f"Host cleanup also failed: {cleanup}")
            else:
                raise error from cleanup

    def start(self):
        assert self.child is None
        assert not self.endpoint.exists() or self.crashed_pid is not None
        with self.log.open("a") as out:
            self.child = subprocess.Popen(
                [*self.argv, "daemon", "run", *self.run_args], stdin=subprocess.DEVNULL,
                stdout=out, stderr=out, env=self.env, start_new_session=self.start_new_session,
            )
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            assert self.child.poll() is None, self.log.read_text()
            try:
                record = json.loads(self.endpoint.read_text())
            except FileNotFoundError:
                pass
            else:
                if record["pid"] == self.crashed_pid and record["pid"] != self.child.pid:
                    time.sleep(0.05)
                    continue
                assert record["pid"] == self.child.pid
                self.crashed_pid = None
                return record
            time.sleep(0.05)
        raise AssertionError(f"Daemon did not publish its endpoint: {self.log.read_text()}")

    def stop(self):
        child, self.child = self.child, None
        if child is None:
            return
        try:
            assert child.poll() is None and self.endpoint.exists(), self.log.read_text()
            # Cleanup covers clone and worker draining plus the final WAL checkpoint.
            # Keep the CLI's lock-release check inside our subprocess deadline.
            started = time.monotonic()
            subprocess.run([*self.argv, "--json", "daemon", "stop", "--timeout", "55"], env=self.env,
                           check=True, stdout=subprocess.DEVNULL, timeout=65)
            elapsed = time.monotonic() - started
            if elapsed > 15:
                print(f"Slow fixture shutdown: {elapsed:.1f}s", flush=True)
            assert child.wait(timeout=90) == 0, self.log.read_text()
            assert not self.endpoint.exists()
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=30)

    def restart(self):
        self.stop()
        return self.start()

    def crash(self):
        child = self.child
        assert child is not None and child.poll() is None
        child.kill()
        assert child.wait(timeout=10) < 0
        self.crashed_pid = child.pid
        self.child = None
