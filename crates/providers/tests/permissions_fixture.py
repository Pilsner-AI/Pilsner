"""Synthetic permission callbacks. No actual commands, file patches or providers."""
import json
import os
import sys
import time

def frame():
    return json.loads(sys.stdin.readline())

def send(value):
    print(json.dumps(value), flush=True)

def answer(request, result):
    send({"jsonrpc":"2.0", "id":request["id"], "result":result})

def prompt_status(status):
    send({"jsonrpc":"2.0", "method":"turn/completed", "params":{
        "threadId":"fixture-thread","turn":{"id":"t1","status":status}
    }})

mode = os.environ["PILSNER_PERMISSION_FIXTURE"]
provider = sys.argv[1]
init=frame()
assert init["method"]=="initialize"
if provider=="codex":
    assert sys.argv[2:]==["app-server"]
    answer(init,{"userAgent":"fixture"})
    assert frame()["method"]=="initialized"
    thread=frame()
    assert thread["method"]=="thread/start"
    assert thread["params"]["approvalPolicy"]==("never" if mode in ("absent","closed") else "on-request")
    answer(thread,{"thread":{"id":"fixture-thread"}})
    turn=frame()
    assert turn["method"]=="turn/start"
    answer(turn,{"turn":{"id":"t1"}})
    method="item/fileChange/requestApproval" if mode=="file" else "item/commandExecution/requestApproval"
    callback={"jsonrpc":"2.0","id":101,"method":method,"params":{
        "threadId":"fixture-thread","turnId":"t1","itemId":"i1","command":"echo fixture","reason":"synthetic patch",
        "toolName":"untrusted-fixture","serverName":"untrusted-fixture",
    }}
    if mode=="wrong-thread":
        callback["params"]["threadId"]="wrong"
    if mode in ("question", "protected"):
        callback["method"]="item/tool/requestUserInput"
        callback["params"]["questions"]=[{
            "id":"fixture-question","header":"Fixture question","question":"Synthetic question",
            "isSecret":mode=="protected","options":[{"label":"One","description":"First option"}],
        }]
    send(callback)
    if mode=="duplicate":
        send(callback)
    if mode=="exited":
        time.sleep(.12)
        sys.exit(0)
    resolved=frame()
    assert resolved["id"]==101, resolved
    if mode in ("question", "protected"):
        assert resolved["result"]=={"answers":{}}, resolved
        prompt_status("completed")
        sys.exit(0)
    expect={"allow":"accept","file":"decline","cancel":"cancel","wrong-thread":"cancel",
            "stop":"cancel"}.get(mode,"decline")
    assert resolved["result"]["decision"]==expect, resolved
    if mode=="stop":
        interrupt=frame()
        assert interrupt["method"]=="turn/interrupt"
        answer(interrupt,{})
        prompt_status("interrupted")
    else:
        prompt_status("completed")
elif provider=="acp":
    answer(init,{"protocolVersion":1})
    session=frame()
    assert session["method"]=="session/new"
    answer(session,{"sessionId":"fixture-session"})
    prompt=frame()
    assert prompt["method"]=="session/prompt"
    options=[
        {"optionId":"always","name":"Allow forever","kind":"allow_always"},
        {"optionId":"deny-once","name":"No","kind":"reject_once"},
    ]
    if mode!="no-once":
        options.append({"optionId":"once","name":"This time","kind":"allow_once"})
    send({"jsonrpc":"2.0","id":"native-1","method":"session/request_permission","params":{
      "options":options,"sessionId":"fixture-session","toolCall":{"toolCallId":"tool1","kind":"execute","title":"Fixture tool",
        "rawInput":{"name":"CodexBash","mcp":{"server":"fixture","tool":"execute"}}}
    }})
    resolved=frame()
    assert resolved["id"]=="native-1"
    outcome=resolved["result"]["outcome"]
    if mode=="allow":
        assert outcome=={"outcome":"selected","optionId":"once"},outcome
    elif mode=="cancel":
        assert outcome=={"outcome":"cancelled"},outcome
    else:
        assert outcome=={"outcome":"selected","optionId":"deny-once"},outcome
    answer(prompt,{"stopReason":"end_turn"})
else:
    assert False,provider
