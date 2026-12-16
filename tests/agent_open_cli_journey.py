#!/usr/bin/env python3
"""Exercise agent open with a fake packaged executable and a disposable daemon."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from mcp_fixture import FixtureHost


def exercise(binary, root):
    # Copy the real CLI into a synthetic package. Every supported launch path
    # in this fixture reaches its adjacent probe, never a desktop installation.
    packaged = root / "package"
    cli_path = packaged / "resources/bin/pilsner"
    cli_path.parent.mkdir(parents=True)
    shutil.copy2(binary, cli_path)
    desktop = packaged / "pilsner-desktop"
    desktop.write_text(
        "#!/bin/sh\n"
        'printf "%s\\n" "$PILSNER_HOME" "${PILSNER_PASSWORD-unset}" "${PILSNER_HOST-unset}" '
        '"${ELECTRON_RUN_AS_NODE-unset}" "$@" > "$AGENT_OPEN_TMP"\n'
        'mv "$AGENT_OPEN_TMP" "$AGENT_OPEN_RESULT"\n'
    )
    desktop.chmod(0o700)
    marker = root / "desktop.args"
    home = root / "pilsner home"
    env = {
        "PATH": os.defpath, "HOME": str(root), "TMPDIR": str(root), "TOKIO_WORKER_THREADS": "2",
        "AGENT_OPEN_RESULT": str(marker), "AGENT_OPEN_TMP": str(root / "desktop.args.tmp"),
        "PILSNER_PASSWORD": "private synthetic password", "ELECTRON_RUN_AS_NODE": "1",
    }

    def invoke(*args, extra=None, flags=("--json",), fail=None):
        result = subprocess.run(
            [cli_path, "--home", home, *flags, *args], env={**env, **(extra or {})},
            capture_output=True, text=True, timeout=65,
        )
        assert env["PILSNER_PASSWORD"] not in result.stdout + result.stderr, result
        if fail:
            assert result.returncode != 0 and not result.stdout, result
            assert json.loads(result.stderr)["error"]["code"] == fail, result
            assert not marker.exists()
        else:
            assert result.returncode == 0 and not result.stderr, result
        return result.stdout

    def launched(agent, server, kind="agent"):
        deadline = time.monotonic() + 5
        while not marker.exists():
            assert time.monotonic() < deadline, "fake desktop did not receive the launch"
            time.sleep(0.02)
        assert marker.read_text().splitlines() == [
            str(home), "unset", "unset", "unset", f"--open-server={server}", f"--open-{kind}={agent}",
        ]
        marker.unlink()

    for name in ("PILSNER_AGENT_ID", "PILSNER_WORKSPACE_ID"):
        invoke("agent", "open", "agent-test", "--server", "srv-test",
               extra={name: "scoped"}, fail="OPEN_SCOPE")
    invoke("agent", "open", "agent-test", "--server", "srv-test",
           extra={"PASEO_DESKTOP_CLI": "1"}, fail="OPEN_FAILED")
    invoke("agent", "open", "agent-test", "--server", "server/other", fail="INVALID_SERVER_ID")
    invoke("agent", "open", "bad#agent", "--server", "srv-test", fail="INVALID_AGENT_ID")
    invoke("agent", "open", "agent-test", fail="OPEN_FAILED")
    assert not home.exists()
    assert json.loads(invoke("--host", "ws://127.0.0.1:1/ws",
                             "agent", "open", "agent-test", "--server", "srv-test")) == {
        "agentId": "agent-test", "serverId": "srv-test", "status": "opened",
    }
    launched("agent-test", "srv-test")
    assert not home.exists()
    print("PASS: explicit identity, separate argv, scoped and invalid input refusal, no daemon side effects")

    home.mkdir(mode=0o700)
    cwd = root / "workspace"
    cwd.mkdir()
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0",
        "providers": {"codex": {"command": "/bin/false", "probe": False}},
    }))
    with FixtureHost(cli_path, home, env) as daemon:
        endpoint = daemon.start()
        workspace = json.loads(invoke("workspace", "create", str(cwd)))
        agent = json.loads(invoke("rpc", "agent.create", json.dumps({
            "workspaceId": workspace["id"], "provider": "codex", "title": "Open fixture",
        })))["id"]
        invoke("agent", "open", "agt_nonexistent", fail="AGENT_NOT_FOUND")
        result = invoke("agent", "open", agent[:15], flags=("--format", "json"))
        assert json.loads(result) == {
            "agentId": agent, "serverId": endpoint["serverId"], "status": "opened",
        }
        launched(agent, endpoint["serverId"])
        assert invoke("agent", "open", agent, flags=("--quiet",)) == f"{agent}\n"
        launched(agent, endpoint["serverId"])
        alias = root / "checkout alias"
        alias.symlink_to(cwd, target_is_directory=True)
        server = endpoint["serverId"]
        workspace_id = workspace["id"]
        project_id = workspace["projectId"]
        for command, target in (
            ("workspace", str(alias)), ("workspace", workspace_id),
            ("project", str(alias)), ("project", project_id),
        ):
            assert json.loads(invoke(command, "open", target)) == {
                "workspaceId": workspace_id, "serverId": server, "status": "opened",
            }
            launched(workspace_id, server, kind="workspace")

        unregistered = root / "unregistered"
        unregistered.mkdir()
        invoke("workspace", "open", str(unregistered), fail="WORKSPACE_NOT_FOUND")
        invoke("project", "open", str(unregistered), fail="PROJECT_NOT_FOUND")
        invoke("workspace", "open", str(root / "missing"), fail="CHECKOUT_PATH_NOT_FOUND")
        invoke("workspace", "open", "ws_nonexistent", fail="WORKSPACE_NOT_FOUND")
        invoke("workspace", "open", workspace_id, extra={"PILSNER_WORKSPACE_ID": workspace_id},
               fail="OPEN_SCOPE")
        invoke("--host", "127.0.0.1:1", "workspace", "open", str(alias),
               fail="REMOTE_OPEN_REQUIRES_ID")
        explicit_project = json.loads(invoke("project", "create", str(unregistered)))
        invoke("project", "open", explicit_project["id"], fail="PROJECT_CHECKOUT_NOT_FOUND")
        assert not list(unregistered.iterdir())
        duplicate = json.loads(invoke("workspace", "create", str(cwd), "--name", "Open duplicate"))
        assert duplicate["id"] != workspace_id
        for command in ("project", "workspace"):
            invoke(command, "open", str(cwd), fail="AMBIGUOUS_WORKSPACE")
        assert invoke("workspace", "open", workspace_id, flags=("--quiet",)) == f"{workspace_id}\n"
        launched(workspace_id, server, kind="workspace")
        assert len(json.loads(invoke("workspace", "list"))) == 2
        assert not list(cwd.iterdir())
    print("PASS: registered agent and workspace resolution, project roots, and ambiguous paths without side effects")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(f"usage: {Path(sys.argv[0]).name} /absolute/path/to/pilsner")
    with tempfile.TemporaryDirectory(prefix="pilsner-agent-open-") as directory:
        exercise(Path(sys.argv[1]).resolve(strict=True), Path(directory))
