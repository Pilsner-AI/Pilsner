#!/usr/bin/env python3
"""Exercise GitHub clone registration over the CLI and pinned graphical wire."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from uuid import uuid4

from mcp_fixture import FixtureHost


WIRE = r"""
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

const home = process.argv[1];
const disconnect = process.argv[2];
const request = JSON.parse(readFileSync(0, "utf8"));
const runtime = join(home, "runtime");
const { listen } = JSON.parse(readFileSync(join(runtime, "endpoint.json"), "utf8"));
assert.match(listen, /^127\.0\.0\.1:\d+$/);
const socket = new WebSocket(`ws://${listen}/ws`);
const timer = setTimeout(() => {
  console.error("Graphical clone fixture timed out");
  process.exit(1);
}, 25000);
const result = await new Promise((resolve, reject) => {
  socket.addEventListener("error", reject, { once: true });
  socket.addEventListener("close", () => {
    if (disconnect && existsSync(disconnect)) resolve({ disconnected: true });
    else reject(new Error("Fixture socket closed"));
  }, { once: true });
  socket.addEventListener("open", () => socket.send(JSON.stringify({
    type: "hello", protocolVersion: 1, clientId: randomUUID(), clientType: "cli",
    auth: { kind: "localCredential", token: readFileSync(join(runtime, "local-credential"), "utf8") },
  })), { once: true });
  socket.addEventListener("message", ({ data }) => {
    const frame = JSON.parse(data);
    if (frame.type === "hello.rejected") {
      reject(new Error("Fixture WebSocket authentication rejected"));
      return;
    }
    const message = frame.message;
    if (message?.payload?.status === "server_info") {
      assert.equal(message.payload.features?.projectGithubClone, true);
      socket.send(JSON.stringify({ type: "session", message: request }));
      if (disconnect) {
        const waiting = setInterval(() => {
          if (existsSync(disconnect)) {
            clearInterval(waiting);
            socket.close();
          }
        }, 20);
      }
    } else if (message?.payload?.requestId === request.requestId) {
      resolve(message);
    }
  });
});
clearTimeout(timer);
socket.close();
console.log(JSON.stringify(result));
"""


def exercise(binary, root):
    home = root / "host"
    source = root / "source"
    parent = root / "Clone destination"
    wrappers = root / "bin"
    for directory in (home, source, parent, wrappers):
        directory.mkdir(mode=0o700)
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "copilot", "opencode", "pi", "omp")},
    }), encoding="utf-8")
    env = {
        "PATH": str(wrappers) + os.pathsep + os.environ.get("PATH", os.defpath),
        "HOME": str(root),
        "TMPDIR": str(root),
        "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_ALLOW_PROTOCOL": "file",
        "GIT_TERMINAL_PROMPT": "0",
    }
    real_git = shutil.which("git", path=os.defpath)
    assert real_git, "Git is required for the fixture"

    def command(*args, cwd=root, data=None, ok=True):
        result = subprocess.run(args, cwd=cwd, env=env, input=data, capture_output=True,
                                text=True, timeout=40)
        assert (result.returncode == 0) == ok, (args, result.stdout, result.stderr)
        return result

    def git(*args, cwd=source):
        return command(real_git, *args, cwd=cwd).stdout.strip()

    git("init", "-q", "-b", "main")
    payload = b"test checkout\n"
    (source / "tracked.txt").write_bytes(payload)
    git("add", "tracked.txt")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture checkout")
    revision = git("rev-parse", "HEAD")

    trace = root / "clones.jsonl"
    alpha = "https://github.com/fixture/alpha.git"
    bravo = "git@github.com:fixture/bravo.git"
    complete = "https://github.com/fixture/charlie.git"
    failure = "https://github.com/fixture/failing.git"
    detached = "https://github.com/fixture/detached.git"

    # Intercept only clone, and never give real Git a network remote to fetch.
    wrapper = wrappers / "git"
    wrapper.write_text(f"#!{sys.executable}\n" + f"""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

git = {real_git!r}
source = {str(source)!r}
trace = Path({str(trace)!r})
allowed = {sorted((alpha, bravo, complete, failure, detached))!r}
failure = {failure!r}
args = sys.argv[1:]
index = 0
while index + 1 < len(args) and args[index] == "-c":
    index += 2
if args[index:index+1] != ["clone"]:
    os.execv(git, [git, *args])

with trace.open("a", encoding="utf-8") as log:
    log.write(json.dumps({{"argv": args, "cwd": str(Path.cwd()),
                          "staged": sorted(p.name for p in Path.cwd().iterdir())}}) + "\\n")
flags, remote, dest = args[index+1:]
assert flags == "--" and remote in allowed and dest == "."
if remote == {detached!r}:
    (trace.parent / "started").touch()
    end = time.monotonic() + 35
    while not (trace.parent / "release").exists():
        if time.monotonic() > end:
            sys.exit(1)
        time.sleep(0.02)
if remote == failure:
    Path("incomplete.txt").write_text("partial checkout", encoding="ascii")
    print("fixture-only clone failure", file=sys.stderr)
    sys.exit(1)
env = {{**os.environ, "GIT_ALLOW_PROTOCOL": "file", "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull, "GIT_TERMINAL_PROMPT": "0"}}
subprocess.run([git, *args[:index], "-c", "protocol.file.allow=always",
                "clone", "--", source, dest], env=env, check=True)
subprocess.run([git, "remote", "set-url", "origin", remote], env=env, check=True)
""", encoding="ascii")
    wrapper.chmod(0o700)

    def cli(*args):
        return json.loads(command(binary, "--home", home, "--json", *args).stdout)

    def clone(repo, *args, ok=True):
        result = command(binary, "--home", home, "clone", repo, "--dir", parent, *args, "--json", ok=ok)
        if not ok:
            assert result.stderr.strip() and not result.stdout.strip()
            return None
        return json.loads(result.stdout)

    def wire(request_id, *, repo="fixture/bravo", protocol="ssh"):
        request = {"type": "project.github.clone.request", "requestId": request_id,
                   "repo": repo, "targetDirectory": str(parent)}
        if protocol is not None:
            request["cloneProtocol"] = protocol
        response = json.loads(command("node", "--input-type=module", "-e", WIRE, home,
                                      data=json.dumps(request)).stdout)
        assert response["type"] == "project.github.clone.response", response
        fields = response["payload"]
        assert fields["requestId"] == request_id
        return fields

    def attempts():
        return [json.loads(line) for line in trace.read_text(encoding="utf-8").splitlines()] if trace.exists() else []

    def verify_checkout(target, remote):
        assert target.parent == parent and (target / "tracked.txt").read_bytes() == payload
        assert git("rev-parse", "HEAD", cwd=target) == revision
        assert git("remote", "get-url", "origin", cwd=target) == remote

    with FixtureHost(binary, home, env) as host:
        host.start()
        assert cli("project", "ls") == [] and cli("workspace", "list") == []

        first = clone("fixture/alpha", "--protocol", "https", "--key", "clone-alpha")
        first_dir = parent / "alpha"
        assert first == {"repo": "fixture/alpha", "checkoutPath": str(first_dir),
                         "projectId": first["projectId"], "projectName": "alpha"}
        verify_checkout(first_dir, alpha)
        assert clone("fixture/alpha", "--protocol", "https", "--key", "clone-alpha") == first
        assert len(attempts()) == 1

        second_key = str(uuid4())
        second = wire(second_key)
        second_dir = parent / "bravo"
        assert second["repo"] == "fixture/bravo" and second["error"] is None
        assert second["checkoutPath"] == str(second_dir)
        descriptor = second["project"]
        assert descriptor["projectRootPath"] == str(second_dir)
        assert descriptor["projectDisplayName"] == "bravo" and descriptor["projectKind"] == "git"
        verify_checkout(second_dir, bravo)

        third = clone(complete)
        third_dir = parent / "charlie"
        assert third["checkoutPath"] == str(third_dir) and third["projectName"] == "charlie"
        verify_checkout(third_dir, complete)
        assert len(attempts()) == 3

        invalid = wire(str(uuid4()), repo="https://fixture-private@github.com/fixture/invalid.git", protocol=None)
        assert invalid["error"] and invalid["project"] is None and invalid["checkoutPath"] is None
        assert "fixture-private" not in json.dumps(invalid)
        assert len(attempts()) == 3

        occupied = parent / "occupied"
        occupied.mkdir()
        marker = occupied / "keep.txt"
        marker.write_text("untouched", encoding="ascii")
        before = set(parent.iterdir())
        clone("fixture/occupied", "--protocol", "https", ok=False)
        clone("https://example.invalid/fixture/refused.git", ok=False)
        clone("fixture/changed", "--protocol", "https", "--key", "clone-alpha", ok=False)
        assert marker.read_text(encoding="ascii") == "untouched"
        assert len(attempts()) == 3 and set(parent.iterdir()) == before

        clone("fixture/failing", "--protocol", "https", "--key", "clone-failure", ok=False)
        assert set(parent.iterdir()) == before, "Failed clone left a staging or destination directory"
        rows = attempts()
        assert [row["argv"][row["argv"].index("clone"):] for row in rows] == [
            ["clone", "--", remote, "."] for remote in (alpha, bravo, complete, failure)
        ]
        for row in rows:
            staged = Path(row["cwd"])
            assert staged.is_relative_to(parent) and staged != parent and staged not in before
            assert not row["staged"] and not staged.exists()

        host.restart()
        clone("fixture/failing", "--protocol", "https", "--key", "clone-failure", ok=False)
        assert clone("fixture/alpha", "--protocol", "https", "--key", "clone-alpha") == first
        replay = wire(second_key)
        assert replay["checkoutPath"] == second["checkoutPath"]
        assert replay["project"]["projectId"] == descriptor["projectId"] and replay["error"] is None
        clone("fixture/changed", "--protocol", "https", "--key", "clone-alpha", ok=False)
        assert attempts() == rows
        projects = cli("project", "ls")
        assert {row["path"]: row["projectId"] for row in projects} == {
            str(first_dir): first["projectId"], str(second_dir): descriptor["projectId"],
            str(third_dir): third["projectId"],
        }
        assert all(row["kind"] == "git" for row in projects)
        assert cli("workspace", "list") == [] and cli("agent", "list") == []

        # Disconnect only after the daemon has reserved the operation and started Git.
        operation = str(uuid4())
        target = parent / "detached"
        body = {"type": "project.github.clone.request", "requestId": operation,
                "repo": detached, "targetDirectory": str(parent)}
        disconnected = command("node", "--input-type=module", "-e", WIRE, home,
                               root / "started", data=json.dumps(body))
        assert json.loads(disconnected.stdout) == {"disconnected": True}
        assert not target.exists()
        assert cli("project", "ls") == projects
        pending = wire(operation, repo=detached, protocol=None)
        assert pending["project"] is None and "uncertain" in pending["error"]
        assert len(attempts()) == len(rows) + 1
        (root / "release").touch()
        end = time.monotonic() + 25
        while not any(row["path"] == str(target) for row in cli("project", "ls")):
            assert time.monotonic() < end, "Accepted clone stopped with its client"
            time.sleep(0.05)
        saved = wire(operation, repo=detached, protocol=None)
        assert saved["checkoutPath"] == str(target) and saved["error"] is None
        verify_checkout(target, detached)
        assert len(attempts()) == len(rows) + 1

        # A host shutdown, unlike a lost browser socket, must interrupt Git.
        (root / "started").unlink()
        (root / "release").unlink()
        nested = parent / "new" / "directory"
        body.update(requestId=str(uuid4()), targetDirectory=str(nested))
        disconnected = command("node", "--input-type=module", "-e", WIRE, home,
                               root / "started", data=json.dumps(body))
        assert json.loads(disconnected.stdout) == {"disconnected": True}
        assert nested.is_dir() and not (nested / "detached").exists()
        host.restart()
        assert list(nested.iterdir()) == [], "Shutdown left an incomplete checkout"
        stopped = json.loads(command("node", "--input-type=module", "-e", WIRE, home,
                                     data=json.dumps(body)).stdout)["payload"]
        assert stopped["project"] is None and "interrupted" in stopped["error"]
        assert len(attempts()) == len(rows) + 2

    print("PASS: clone CLI and wire, isolated Git staging, disconnect, host shutdown and durable replay")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="project-clone-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
