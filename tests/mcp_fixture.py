"""Own the exact foreground daemon used by one disposable MCP journey."""
import json
import subprocess
import time


class FixtureHost:
    def __init__(self, binary, home, env, *, run_args=()):
        self.argv = [binary, "--home", home]
        self.run_args = run_args
        self.env = {"TOKIO_WORKER_THREADS": "2", **env}
        self.endpoint = home / "runtime/endpoint.json"
        self.log = home / "fixture.log"
        self.child = None

    def __enter__(self):
        return self

    def __exit__(self, kind, error, traceback):
        try:
            self.stop()
        except Exception as cleanup:
            if error is None:
                raise
            error.add_note(f"Host cleanup also failed: {cleanup}")

    def start(self):
        assert self.child is None and not self.endpoint.exists()
        with self.log.open("a") as out:
            self.child = subprocess.Popen(
                [*self.argv, "daemon", "run", *self.run_args], stdin=subprocess.DEVNULL,
                stdout=out, stderr=out, env=self.env,
            )
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            assert self.child.poll() is None, self.log.read_text()
            if self.endpoint.exists():
                record = json.loads(self.endpoint.read_text())
                assert record["pid"] == self.child.pid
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
