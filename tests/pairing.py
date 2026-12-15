"""Real encrypted relay and two independent hosts. Never print the pairing invitation."""
import json, os, subprocess, sys, tempfile
from pathlib import Path

from cli_deadlines import cli_timeout

cli=Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="pilsner-links-") as temp:
    root=Path(temp)
    env={"PATH":os.environ["PATH"],"HOME":temp}
    host=root/"machine"
    host.mkdir(mode=0o700)
    device=root/"viewer"
    relay=subprocess.Popen([cli.with_name("pilsner-relay"),"--listen","127.0.0.1:0"],stderr=subprocess.PIPE,text=True,env=env)
    def invoke(home,*args,data=None,fails=False):
        r=subprocess.run([cli,"--home",home,"--json",*args],capture_output=True,env=env,input=data,text=True,timeout=cli_timeout(args, 20))
        if fails:
            assert r.returncode != 0, args
            return None
        assert r.returncode==0, (args,r.stderr[:200])
        return json.loads(r.stdout)
    active=False
    try:
        address=relay.stderr.readline().strip().split()[-1]
        (host/"config.json").write_text(json.dumps({"listen":"127.0.0.1:0","relayUrl":"ws://"+address}))
        status=invoke(host,"daemon","start")
        active=True
        invite=invoke(host,"host","invite")["invitation"]
        link=invoke(device,"host","pair","--name","reader",data=invite)
        assert link["scope"]=="observe"
        assert invoke(device,"host","status",link["id"])["serverId"]==status["serverId"]
        invoke(device,"host","send",link["id"],"unknown","denied",fails=True)
        invoke(host,"daemon","restart")
        assert invoke(device,"host","status",link["id"])["serverId"]==status["serverId"]
        assert invoke(host,"host","revoke",link["device_id"])["revoked"]
        invoke(device,"host","status",link["id"],fails=True)
        print("PASS: owner, relay, viewer, scope denial, restart and revocation")
    finally:
        if active:invoke(host,"daemon","stop")
        relay.terminate()
        relay.wait(timeout=5)
