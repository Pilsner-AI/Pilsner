"""Synthetic MSP approvals. Never executes a tool."""
import json
import os
import sys
import uuid

mode = os.environ["MUSE_PERMIT_FIXTURE"]

def read(method):
    msg = json.loads(sys.stdin.readline())
    assert msg["method"] == method, msg
    return msg

def send(**kwargs):
    print(json.dumps({"jsonrpc": "2.0", **kwargs}), flush=True)

def reply(request, **kwargs):
    send(id=request["id"], result=kwargs)

def notify(method, **kwargs):
    send(method=method, params={"sessionId": "session", **kwargs})

reply(read("initialize"), schema={"fingerprint":"sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f"})
read("initialized")
reply(read("session/start"), session={"sessionId":"session","workspaceRoot":os.getcwd(),
                                     "status":"idle","approvalMode":{"mode":"onRequest"}}, viewCursor="cursor")
prompt = read("turn/start")
reply(prompt, commandId=prompt["params"]["commandId"], status="accepted", disposition="started", turnId="turn")

choices = [{"choiceId":"always","scope":"session","decision":"approvedForSession"},
           {"choiceId":"once","scope":"once","decision":"approved"},
           {"choiceId":"deny","scope":"once","decision":"denied"},
           {"choiceId":"abort","scope":"once","decision":"abort"}]
approval = {"sessionId":"session","turnId":"turn","approvalId":"a",
            "toolName":"fixture_tool", "subject":{"kind":"tool","toolName":"fixture_tool"},
            "currentRequirementId":{"approvalId":"a","sourceIndex":7},
            "availableChoices":choices,"rawArgs":"fixture-private-args"}
notify("approval/requested", **{**approval, "turnId":"old-turn"})
if mode == "ambiguous":
    choices.append({"choiceId":"second_once","scope":"once","decision":"approved"})
if mode == "missing":
    del approval["currentRequirementId"]
if mode == "subagent":
    approval["subagentOrigin"] = {"sessionId":"child"}
send(id="present", method="approval/request", params=approval)
receipt = json.loads(sys.stdin.readline())
assert receipt["id"] == "present"
if mode in ("ambiguous", "unavailable", "subagent", "missing"):
    assert "error" in receipt
    assert not sys.stdin.readline()
    sys.exit()
assert receipt["result"] == {}
send(method="approval/requested", params=approval)

def check(source, expected):
    decision = read("approval/decide")
    args = decision["params"]
    assert args["sessionId"] == "session" and args["approvalId"] == "a"
    assert args["requirementId"] == {"approvalId":"a","sourceIndex":source}
    assert args["choiceId"] == expected
    command = args["commandId"]
    assert uuid.UUID(command).version == 7
    return decision, command

expected = {"allow":"once","deny":"deny","timeout":"deny","cancel":"abort","reject":"once","stages":"once"}[mode]
decision, command = check(7, expected)
if mode == "reject":
    send(id=decision["id"], error={"code":-32053,"message":"fixture-private-diagnostic"})
    assert not sys.stdin.readline()
    sys.exit()
if mode == "stages":
    updated = {k:v for k,v in approval.items() if k != "turnId"}
    updated["currentRequirementId"] = {"approvalId":"a","sourceIndex":8}
    updated["change"] = {"kind":"nextRequirement"}
    send(method="approval/updated", params=updated)
    reply(decision, commandId=command, approvalId="a", status="accepted", terminal=False)
    decision, command = check(8, "deny")
    expected = "deny"
if mode == "cancel":
    interrupt = read("turn/interrupt")
    reply(interrupt, commandId=interrupt["params"]["commandId"], status="accepted", turnId="turn")
notify("approval/resolved", turnId="turn", approvalId="a", decidedByCommandId=command,
       decision={"once":"approved","deny":"denied","abort":"abort"}[expected])
reply(decision, commandId=command, approvalId="a", status="accepted", terminal=True)
notify("turn/completed", turnId="turn", terminal="cancelled" if mode == "cancel" else "completed")
