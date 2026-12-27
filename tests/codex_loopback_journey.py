#!/usr/bin/env python3
"""Check real Codex lifecycle against a synthetic, loopback-only model."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from mcp_fixture import FixtureHost


def prepare_model(binary, root, url, native_write=False):
    codex = root / "codex"
    codex.mkdir(mode=0o700)
    # The offline launcher provides isolation for the browser's fixed tool call.
    # The fixture already runs inside Pilsner's guarded offline namespace.
    # Disable Codex's nested bubblewrap so catalog probes and turns can run on
    # hosts that do not expose user namespaces to child processes.
    sandbox = 'sandbox_mode = "danger-full-access"\n'
    (codex / "config.toml").write_text(
        'model = "fixture-model"\nmodel_provider = "fixture"\n'
        'approval_policy = "never"\ncheck_for_update_on_startup = false\n'
        f'{sandbox}'
        '[model_providers.fixture]\nname = "Loopback model fixture"\n'
        f'base_url = "{url}/v1"\nwire_api = "responses"\n'
        'requires_openai_auth = false\n'
    )
    return {
        "command": str(binary), "probe": False,
        "models": [{"id": "fixture-model", "isDefault": True}],
        "defaultModel": "fixture-model",
        "env": {"CODEX_HOME": str(codex)},
    }


def exercise(codex_binary, host_binary, root):
    model = Path(__file__).with_name("codex_loopback_model.py")
    env = {"HOME": str(root), "PATH": os.defpath, "LANG": "C.UTF-8",
           "TMPDIR": tempfile.gettempdir(), "TOKIO_WORKER_THREADS": "2",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    project = root / "project"
    project.mkdir()
    home = root / "home"
    home.mkdir(mode=0o700)
    with subprocess.Popen([sys.executable, "-B", model, root],
                          env=env, stdout=subprocess.PIPE, text=True) as server:
        try:
            port = int(server.stdout.readline())
            provider = prepare_model(codex_binary, root, f"http://127.0.0.1:{port}")
            (home / "config.json").write_text(json.dumps({
                "listen": "127.0.0.1:0", "relayEnabled": False,
                "providers": {"codex": provider, **{
                    name: {"disabled": True, "probe": False} for name in
                    ("claude", "copilot", "omp", "opencode", "pi")
                }},
            }))

            def cli(*args):
                result = subprocess.run([host_binary, "--home", home, "--json", *args], env=env,
                                        text=True, capture_output=True, timeout=60)
                assert result.returncode == 0, (args, result.stderr)
                return json.loads(result.stdout)

            def rpc(method, **args):
                return cli("rpc", method, json.dumps(args))

            with FixtureHost(host_binary, home, env) as host:
                host.start()
                workspace = cli("workspace", "create", project)["id"]
                agent = rpc("agent.create", workspaceId=workspace, provider="codex",
                            model="fixture-model", title="Real Codex fixture")["id"]

                def turn(marker):
                    rpc("agent.send", id=agent, prompt=f"Reply with exactly {marker} and nothing else.")
                    status = cli("wait", agent, "--timeout", "30s")
                    assert status["status"] == "idle", (status, rpc("agent.logs", id=agent))
                    logs = rpc("agent.logs", id=agent)
                    assert any(row["data"].get("text") == marker for row in logs
                               if row["kind"] == "text_delta"), logs
                    return status["sessionId"]

                thread = turn("CODEX_FIXTURE_INITIAL")
                assert isinstance(thread, str) and thread
                assert rpc("agent.archive", id=agent)["archived"]
                assert not rpc("agent.restore", id=agent)["archived"]
                assert turn("CODEX_FIXTURE_RESTORED") == thread
                print("PASS: real Codex app-server continued its native thread after Pilsner archive")
        finally:
            server.terminate()


if __name__ == "__main__":
    if sys.argv[1] == "--config":
        native_write = sys.argv[5:] == ["--native-write"]
        if native_write and os.environ.get("PILSNER_OFFLINE") != "1":
            raise SystemExit("Run the native-write fixture in the offline launcher")
        print(json.dumps(prepare_model(Path(sys.argv[2]).resolve(), Path(sys.argv[3]),
                                       sys.argv[4], native_write=native_write)))
    else:
        with tempfile.TemporaryDirectory(prefix="pilsner-codex-loopback-") as tmp:
            exercise(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), Path(tmp))
