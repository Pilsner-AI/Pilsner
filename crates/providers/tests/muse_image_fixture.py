"""Synthetic MSP image peer, shared by the direct provider and CLI journey."""
import json
from pathlib import Path
import sys

PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"
FINGERPRINT = "sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f"
SESSION = "msp-image-fixture"
IMAGE = {"type": "image", "base64Data": PNG, "mediaType": "image/png"}


def peer(journal):
    assert sys.argv[2:] == ["serve", "--sandbox-network", "proxy-only"]

    def read():
        value = json.loads(sys.stdin.readline())
        assert value["jsonrpc"] == "2.0"
        return value

    def emit(**frame):
        print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)

    def respond(request, **result):
        emit(id=request["id"], result=result)

    def notify(method, **payload):
        emit(method=method, params={"sessionId": SESSION, **payload})

    init = read()
    assert init["method"] == "initialize"
    respond(init, schema={"fingerprint": FINGERPRINT})
    assert read()["method"] == "initialized"
    opened = read()
    method, params = opened["method"], opened["params"]
    if method == "session/start":
        assert params["workspaceRoot"] == str(Path.cwd())
        prompt, turn = "Inspect this image", "mixed"
    else:
        assert method == "session/resume" and params["sessionId"] == SESSION
        prompt, turn = "", "image-only"
    respond(opened, session={
        "sessionId": SESSION, "workspaceRoot": str(Path.cwd()), "status": "idle",
        "activeTurnId": None, "approvalMode": {"mode": "onRequest"},
    }, viewCursor="fixture-cursor", pendingRequests=[])
    submitted = read()
    params = submitted["params"]
    assert submitted["method"] == "turn/start" and params["ifBusy"] == "queue"
    assert params["sessionId"] == SESSION and params["displayText"] == prompt
    expected = [{"type": "text", "text": prompt}] if prompt else []
    assert params["input"] == [*expected, IMAGE]
    with journal.open("a", encoding="utf-8") as stream:
        print(json.dumps({"turn": turn, "displayText": params["displayText"]}), file=stream)
    command = params["commandId"]
    respond(submitted, commandId=command, status="accepted", turnId=turn, disposition="started")
    notify("turn/started", commandId=command, turnId=turn)
    notify("item/completed", item={"kind": "userMessage", "itemId": "echo", "turnId": turn,
                                   "revision": 1, "text": prompt, "attachments": [IMAGE]})
    notify("item/completed", item={"kind": "agentMessage", "itemId": "answer", "turnId": turn,
                                   "revision": 1, "text": f"seen:{turn}"})
    notify("turn/completed", terminal="completed", turnId=turn)


if __name__ == "__main__":
    peer(Path(sys.argv[1]))
