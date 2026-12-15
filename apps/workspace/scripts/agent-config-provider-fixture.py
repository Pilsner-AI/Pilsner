"""Synthetic ACP catalog and session peer, with only in-memory configuration."""
import json
import pathlib
import sys

home = pathlib.Path(sys.argv[1])
settings = {"models": "alpha", "modes": "review", "effort": "low"}
choices = [
    ("models", "model", [("alpha", "Fixture Alpha"), ("beta", "Fixture Beta")]),
    ("modes", "mode", [("review", "Fixture Review"), ("implement", "Fixture Implement")]),
    ("effort", "thought_level", [("low", "Fixture Low"), ("high", "Fixture High")]),
]


def options():
    return [
        {"id": key, "category": category, "name": category, "type": "select",
         "currentValue": settings[key],
         "options": [{"group": "fixture", "name": "Fixture group",
                      "options": [{"value": value, "name": name} for value, name in values]}]}
        for key, category, values in choices
    ]


def send(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)


def log(method, **params):
    with (home / "acp-fixture.jsonl").open("a", encoding="utf-8") as file:
        print(json.dumps({"method": method, **params}), file=file)


session = "fixture-config-session"
for line in sys.stdin:
    request = json.loads(line)
    method, params = request["method"], request.get("params", {})
    if method == "initialize":
        log(method)
        result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif method == "session/new":
        log(method)
        result = {"sessionId": session, "configOptions": options()}
    elif method == "session/load":
        assert params["sessionId"] == session
        log(method, session=session)
        result = {"configOptions": options()}
    elif method == "session/set_config_option":
        config, value = params["configId"], params["value"]
        assert params["sessionId"] == session
        assert any(key == config and any(candidate == value for candidate, _ in values)
                   for key, _, values in choices)
        settings[config] = value
        log(method, config=config, value=value)
        result = {"configOptions": options()}
    elif method == "session/prompt":
        assert params["sessionId"] == session
        text = params["prompt"][0]["text"]
        log(method, text=text, settings=settings)
        send({"method": "session/update", "params": {"sessionId": session, "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Fixture received: " + text}}}})
        result = {"stopReason": "end_turn"}
    elif method == "session/close":
        result = {}
    else:
        raise AssertionError(f"unexpected ACP method {method}")
    send({"id": request["id"], "result": result})
