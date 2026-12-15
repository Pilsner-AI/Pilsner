"""Synthetic stdio provider. This fixture never loads installed agents or credentials."""
import json
import os
import sys

def read():
    return json.loads(sys.stdin.readline())

def out(value):
    print(json.dumps(value), flush=True)

def response(request, value):
    out({"jsonrpc": "2.0", "id": request["id"], "result": value})

def notice(method, params):
    out({"jsonrpc": "2.0", "method": method, "params": params})

provider, *argv = sys.argv[1:]
if provider == "codex":
    assert argv == ["app-server"]
    req = read()
    assert req["method"] == "initialize"
    response(req, {"userAgent": "fixture"})
    assert read()["method"] == "initialized"
    req = read()
    assert req["method"] in ("thread/start", "thread/resume")
    assert req["params"]["cwd"] == os.getcwd()
    if req["method"] == "thread/resume":
        assert req["params"]["threadId"] == "synthetic-thread"
    response(req, {"thread": {"id": "synthetic-thread"}})
    req = read()
    assert req["method"] == "turn/start"
    prompt = req["params"]["input"][0]["text"]
    response(req, {"turn": {"id": "t1"}})
    notice("turn/started", {"threadId": "synthetic-thread", "turn": {"id": "t1"}})
    notice("item/agentMessage/delta", {"threadId": "someone-else", "delta": "wrong-thread"})
    notice("item/agentMessage/delta", {"threadId": "synthetic-thread", "delta": prompt})
    if prompt == "usage":
        usage = {"total": {"inputTokens": 1000, "cachedInputTokens": 400, "outputTokens": 200, "reasoningOutputTokens": 20, "totalTokens": 1200},
                 "last": {"inputTokens": 80, "cachedInputTokens": 30, "outputTokens": 20, "reasoningOutputTokens": 5, "totalTokens": 100},
                 "modelContextWindow": 200000}
        sample = {"threadId": "synthetic-thread", "turnId": "t1", "tokenUsage": usage}
        for params in [sample, sample, {**sample, "threadId": "elsewhere"}, {**sample, "turnId": "stale"}]:
            notice("thread/tokenUsage/updated", params)
        notice("thread/tokenUsage/updated", {**sample, "tokenUsage": {"total": {"total_tokens": 1300}, "last": {"total_tokens": 30, "inputTokens": -1}, "model_context_window": 200000}})
    if prompt in ("hold", "hang"):
        try:
            req = read()
        except (EOFError, ValueError):
            sys.exit(0)
        if req["method"] == "turn/steer":
            assert req["params"]["expectedTurnId"] == "t1"
            guidance = req["params"]["input"][0]["text"]
            if guidance == "reject-steer":
                out({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -1, "message": "rejected"}})
            elif guidance != "lost-steer":
                response(req, {"turnId": "t1"})
            status = "completed"
        else:
            assert req["method"] == "turn/interrupt"
            if prompt == "hang":
                while True:
                    read()
            response(req, {})
            status = "interrupted"
    else:
        status = "completed"
    notice("turn/completed", {"threadId": "synthetic-thread", "turn": {"id": "t1", "status": status}})
elif provider == "acp":
    req = read()
    assert req["method"] == "initialize"
    response(req, {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}})
    req = read()
    assert req["method"] == "session/load" and req["params"]["sessionId"] == "existing"
    response(req, {"configOptions": [{"id": "available-models", "category": "model"}]})
    req = read()
    assert req["method"] == "session/set_config_option" and req["params"]["value"] == "one"
    response(req, {})
    req = read()
    assert req["method"] == "session/prompt"
    notice("session/update", {"sessionId": "existing", "update": {"sessionUpdate": "agent_message_chunk", "content": {"text": "hello"}}})
    out({"jsonrpc": "2.0", "id": "server:p1", "method": "session/request_permission", "params": {}})
    denied = read()
    assert denied["id"] == "server:p1" and denied["result"]["outcome"]["outcome"] == "cancelled"
    response(req, {"stopReason": "end_turn"})
elif provider == "claude":
    assert "--stream-json" not in argv and "--include-partial-messages" in argv
    assert argv[argv.index("--resume") + 1] == "existing"
    req = read()
    assert req["type"] == "user" and req["message"]["content"][0]["text"] == "hello"
    out({"type": "system", "subtype": "init", "session_id": "existing"})
    out({"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": "hello"}}})
    out({"type": "assistant", "message": {"content": [{"type": "text", "text": "hello"}]}})
    result = {"type": "result", "subtype": "success", "result": "hello"}
    if os.environ.get("FIXTURE_USAGE") == "claude":
        result.update({"usage": {"input_tokens": 100, "cache_read_input_tokens": 500, "cache_creation_input_tokens": 70, "output_tokens": 20,
                                 "iterations": [{"input_tokens": 5, "output_tokens": 3}, {"input_tokens": 20, "cache_read_input_tokens": 35, "output_tokens": 2}]},
                       "total_cost_usd": 0.05, "modelUsage": {"fixture-claude": {"contextWindow": 200000}}})
    out(result)
elif provider in ("pi", "omp"):
    assert argv == ["--mode", "rpc" if provider == "pi" else "rpc-ui"]
    req = read()
    assert req["type"] == "get_state"
    out({"type": "response", "id": req["id"], "command": "get_state", "success": True, "data": {"sessionFile": "/test/transcript.jsonl"}})
    req = read()
    assert req["type"] == "prompt" and req["message"] == "hello"
    out({"type": "response", "id": req["id"], "command": "prompt", "success": True})
    out({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "hello"}})
    out({"type": "agent_end", "messages": [{"role": "assistant", "stopReason": "stop"}]})
elif provider == "opencode":
    assert argv == ["run", "--format", "json", "--", "hello"]
    out({"type": "step_start", "sessionID": "oc123"})
    out({"type": "step_finish", "sessionID": "oc123"})
    out({"type": "text", "sessionID": "oc123", "part": {"text": "hello"}})
    out({"type": "step_finish", "sessionID": "oc123"})
else:
    sys.exit(23)
