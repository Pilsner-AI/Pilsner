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
            return r.stderr
        assert r.returncode==0, (args,r.stderr[:200])
        return json.loads(r.stdout)
    active=False
    viewer_active=False
    try:
        address=relay.stderr.readline().strip().split()[-1]
        (host/"config.json").write_text(json.dumps({"listen":"127.0.0.1:0","relayUrl":"ws://"+address}))
        status=invoke(host,"daemon","start")
        active=True
        invite=invoke(host,"host","invite")["invitation"]
        link=invoke(device,"host","pair","--name","reader",data=invite)
        assert link["scope"]=="observe"
        assert invoke(device,"host","status",link["id"])["serverId"]==status["serverId"]
        host_id=link["id"]
        assert invoke(device,"host","inspect",host_id)=={**link,"metadata":{}}
        updated=invoke(device,"host","update",host_id,"--label","Build host",
                       "--meta","region=one","--meta","region=two",
                       "--meta","detail=a=b","--meta","unused=", "--remove-meta","unused")
        assert updated=={**link,"label":"Build host","metadata":{"region":"two","detail":"a=b"}}
        assert invoke(device,"host","inspect",host_id)==updated
        for options in [
            ("--meta","malformed"), ("--meta","=missing"), ("--meta","x=" + "v" * 4097),
            ("--remove-meta",""), ("--meta","x=control\nvalue"), ("--meta","\n=bad"),
            ("--replace-identity",), ("--connection","ws://127.0.0.1:1"),
        ]:
            invoke(device,"host","update",host_id,"--label","not committed",*options,fails=True)
            assert invoke(device,"host","inspect",host_id)==updated
        invoke(device,"host","inspect","srv_unknown",fails=True)
        invoke(device,"host","update","srv_unknown","--meta","x=y",fails=True)
        error=invoke(device,"host","inspect",host_id,"agt_missing",fails=True)
        assert "host_operation_failed" in error
        invoke(device,"host","send",host_id,"unknown","denied",fails=True)
        disabled={**updated,"enabled":False}
        assert invoke(device,"host","disable",host_id)==disabled
        assert invoke(device,"host","disable",host_id)==disabled
        assert invoke(device,"host","inspect",host_id)==disabled
        assert invoke(device,"host","ls")==[{**link,"label":"Build host","enabled":False}]
        for action in [("status",host_id), ("inspect",host_id,"agt_missing"),
                       ("status","Build host"), ("send",host_id,"unknown","denied")]:
            error=invoke(device,"host",*action,fails=True)
            assert ("registered host is disabled" if action[1]==host_id else
                    "invalid link identifier" if " " in action[1] else "unknown registered host") in error
        (device/"config.json").write_text('{"listen":"127.0.0.1:0"}')
        invoke(device,"daemon","start")
        viewer_active=True
        invoke(host,"daemon","restart")
        invoke(device,"daemon","restart")
        directory=invoke(device,"rpc","host.directory","{}")
        assert directory["hosts"]==[{"registrationId":host_id,"serverId":host_id,
                                      "label":"Build host","status":"disabled"}]
        assert invoke(device,"host","inspect",host_id)==disabled
        assert invoke(device,"host","enable",host_id)==updated
        assert invoke(device,"host","status",host_id)["serverId"]==status["serverId"]
        assert invoke(host,"host","revoke",link["device_id"])["revoked"]
        invoke(device,"host","status",link["id"],fails=True)
        assert invoke(device,"host","inspect",host_id)==updated
        cleared=invoke(device,"host","update",host_id,"--label","","--remove-meta","region",
                       "--meta","comment=")
        assert cleared=={**link,"metadata":{"detail":"a=b","comment":""}}
        assert invoke(device,"host","inspect",host_id)==cleared
        assert invoke(device,"host","rm",host_id)==cleared
        invoke(device,"host","rm",host_id,fails=True)
        invoke(device,"host","enable",host_id,fails=True)
        invoke(device,"host","disable",host_id,fails=True)
        assert invoke(device,"host","remove",host_id)=={"removed":False}
        assert invoke(device,"host","ls")==[]
        print("PASS: pairing, durable disable/enable, scope denial, restart, revocation and rm")
    finally:
        if viewer_active:invoke(device,"daemon","stop")
        if active:invoke(host,"daemon","stop")
        relay.terminate()
        relay.wait(timeout=5)
