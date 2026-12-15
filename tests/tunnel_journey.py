#!/usr/bin/env python3
"""Verify profile admission and revocation with a local process that never connects."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from cli_deadlines import cli_timeout

cli=Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="pilsner-test-") as tmp:
    base=Path(tmp)
    home=base/"host"
    home.mkdir(mode=0o700)
    cwd=base/"project"
    cwd.mkdir()
    config={"listen":"127.0.0.1:0"}
    local=home/"config.json"
    local.write_text(json.dumps(config))
    tool=base/"synthetic"
    marker=base/"tunnel.pid"
    tool.write_text("""#!/usr/bin/python3
import os, pathlib, signal, sys
assert sys.argv[1:]==["tunnel","--no-autoupdate","--config","/dev/null","--url","http://127.0.0.1:3101"]
pathlib.Path(__file__).with_name("tunnel.pid").write_text(str(os.getpid()))
print("https://fixture.trycloudflare.com",flush=True)
signal.pause()
""")
    tool.chmod(0o700)

    def run(*args, fail=False):
        result=subprocess.run([cli, "--json","--home",home,*args],capture_output=True,
                              timeout=cli_timeout(args, 35),text=True,env={"PATH":os.environ["PATH"]})
        if fail:
            assert result.returncode != 0, args
            return
        assert result.returncode == 0,(args,result.stderr)
        return json.loads(result.stdout)

    def gone(pid):
        until=time.monotonic()+3
        while time.monotonic()<until:
            if not Path("/proc",pid).exists():
                return
            time.sleep(.03)
        raise AssertionError("fixture process survived revocation")

    run("daemon","start")
    try:
        wid=run("workspace","create",cwd)["id"]
        def tunnel(action,fail=False):
            return run("exec",wid,"tunnel."+action,json.dumps({"profile":"preview"}),fail=fail)
        assert tunnel("list")==[]
        tunnel("open",fail=True)
        profiles={"version":1,"enabled":True,"profiles":[{
            "provider":"cloudflared","id":"preview","binary":str(tool),
            "workspaceIds":[wid],"localHost":"127.0.0.1","localPort":3101}]}
        (home/"data/tunnel-profiles.json").write_text(json.dumps(profiles))
        run("daemon","reload")
        tunnel("open",fail=True)
        assert not marker.exists()
        for event in ("revoke","archive"):
            local.write_text(json.dumps({**config,"trustedWorkspaces":[wid]}))
            run("daemon","reload")
            assert tunnel("list")[0]["id"]=="preview"
            assert tunnel("open")["status"]=="ready"
            pid=marker.read_text()
            assert tunnel("status")["url"]=="https://fixture.trycloudflare.com"
            if event=="revoke":
                local.write_text(json.dumps(config))
                run("daemon","reload")
                assert tunnel("list")==[]
            else:
                run("workspace","archive",wid)
            gone(pid)
            tunnel("status",fail=True)
        print("PASS: operator opt-in, trust, process ownership, revocation and archive")
    finally:
        run("daemon","stop")
