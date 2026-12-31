"""Synthetic stdio provider. This fixture never loads installed agents or credentials."""
import json
import os
import sys

def read():
    message = json.loads(sys.stdin.readline())
    if "CODEX_CONTROLS_LOG" in os.environ:
        with open(os.environ["CODEX_CONTROLS_LOG"], "a") as log:
            log.write(json.dumps(message) + "\n")
    return message

def out(value):
    print(json.dumps(value), flush=True)

def response(request, value):
    out({"jsonrpc": "2.0", "id": request["id"], "result": value})

def notice(method, params):
    out({"jsonrpc": "2.0", "method": method, "params": params})

provider, *argv = sys.argv[1:]
if provider == "codex":
    if argv == ["catalog", "app-server"]:
        os.environ.pop("CODEX_CONTROLS_LOG", None)
        req = read()
        assert req["method"] == "initialize"
        response(req, {"userAgent": "fixture"})
        assert read()["method"] == "initialized"
        req = read()
        assert req["method"] == "model/list"
        response(req, {"data": [
            {"id": model, "isDefault": model == "fixture-model",
             "supportedReasoningEfforts": [{"reasoningEffort": "high"}]}
            for model in ("fixture-model", "fixture-review-model")
        ]})
        req = read()
        assert req["method"] == "collaborationMode/list"
        response(req, {"data": []})
        sys.exit(0)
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
    thread = {"thread": {"id": "synthetic-thread"}}
    if os.environ.get("CODEX_CONTROLS_MODEL"):
        thread.update({"model": os.environ["CODEX_CONTROLS_MODEL"], "reasoningEffort": "low"})
    response(req, thread)
    req = read()
    assert req["method"] == "turn/start"
    for image in req["params"]["input"][1:]:
        assert image["type"] == "localImage"
        assert os.stat(image["path"]).st_mode & 0o077 == 0
        with open(image["path"], "rb") as source:
            assert source.read() == b"fixture"
    if os.environ.get("THINKING_FIXTURE"):
        assert req["params"].get("effort") == "high"
    prompt = req["params"]["input"][0]["text"]
    response(req, {"turn": {"id": "t1"}})
    notice("turn/started", {"threadId": "synthetic-thread", "turn": {"id": "t1"}})
    notice("item/agentMessage/delta", {"threadId": "someone-else", "delta": "wrong-thread"})
    if "outputSchema" in req["params"] and "CODEX_STRUCTURED_FIXTURE" in os.environ:
        text = json.loads(os.environ["CODEX_STRUCTURED_FIXTURE"])[prompt]
        notice("item/completed", {"threadId": "synthetic-thread", "turnId": "t1",
                                  "item": {"type": "agentMessage", "id": "structured", "text": text}})
    else:
        notice("item/agentMessage/delta", {"threadId": "synthetic-thread", "delta": prompt})
    if prompt == "child-observation":
        def stage(method, thread, **params):
            notice(method, {"threadId": thread, **params})
        def spawn(parent, child, call, method="item/completed", **extra):
            stage(method, parent, item={"type": "collabAgentToolCall", "tool": "spawnAgent",
                                       "id": call, "receiverThreadIds": [child], **extra})
        spawn("foreign", "orphan", "untrusted-call")
        spawn("synthetic-thread", "invalid", "mismatched-sender", senderThreadId="foreign")
        spawn("synthetic-thread", "z" * 300, "oversize-id")
        stage("item/completed", "synthetic-thread",
              item={"type": "collabAgentToolCall", "tool": "spawnAgent", "id": "mixed-list",
                    "receiverThreadIds": ["mixed", 5]})
        stage("item/completed", "synthetic-thread",
              item={"type": "collabAgentToolCall", "tool": "spawnAgent", "id": "overbound",
                    "receiverThreadIds": ["many" + str(i) for i in range(17)]})
        notice("item/completed", {"cwd": os.getcwd(), "item": {"type": "subAgentActivity",
              "kind": "started", "id": "missing-call", "agentThreadId": "unscoped"}})
        spawn("synthetic-thread", "child", "spawn-call", "item/started")
        spawn("synthetic-thread", "child", "spawn-call")
        stage("turn/started", "child", turn={"id": "child-turn"})
        stage("codex/event/item_completed", "child",
              msg={"type": "item_completed", "item": {"type": "subAgentActivity", "kind": "started",
                   "id": "nested-call", "agentThreadId": "grandchild"}})
        spawn("grandchild", "child", "cycle-attempt")
        for foreign in ("orphan", "invalid", "unscoped", "mixed", "many0", "unknown"):
            stage("item/agentMessage/delta", foreign, itemId="foreign-item", delta="private-fixture")
        notice("item/agentMessage/delta", {"cwd": os.getcwd(), "itemId": "lost", "delta": "private-fixture"})
        stage("item/agentMessage/delta", "child", turnId="wrong-turn", itemId="first", delta="private-fixture")
        stage("item/agentMessage/delta", "child", turnId="child-turn", itemId="first", delta="child-only")
        for _ in range(2):
            stage("item/completed", "child", turnId="child-turn",
                  item={"type": "agentMessage", "id": "first", "text": "child-only suffix"})
        stage("item/completed", "grandchild", item={"type": "agentMessage", "id": "final", "text": "nested-only"})
        stage("item/agentMessage/delta", "child", itemId="large", delta="private-fixture" * 4000)
        stage("item/reasoning/textDelta", "child", itemId="think", delta="private-fixture")
        stage("item/started", "child", item={"type": "commandExecution", "id": "tool", "command": "private-fixture"})
        stage("item/completed", "child", item={"type": "commandExecution", "id": "tool", "output": "private-fixture"})
        stage("item/started", "synthetic-thread", item={"type": "commandExecution", "id": "parent-tool", "command": "echo fixture"})
        out({"jsonrpc": "2.0", "method": "item/commandExecution/requestApproval", "id": "child-approval",
             "params": {"threadId": "child", "turnId": "child-turn", "itemId": "tool", "command": "private-fixture"}})
        approval = read()
        assert approval["id"] == "child-approval"
        assert approval["result"]["decision"] in ("decline", "cancel")
        stage("turn/completed", "child", turn={"id": "child-turn", "status": "completed"})
        guide = read()
        assert guide["method"] == "turn/steer"
        assert guide["params"]["threadId"] == "synthetic-thread" and guide["params"]["expectedTurnId"] == "t1"
        response(guide, {"turnId": "t1"})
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
elif provider == "acp" and os.environ.get("ACP_REOPEN_FIXTURE"):
    scenario = os.environ["ACP_REOPEN_FIXTURE"]
    capabilities = {
        "loadSession": scenario == "load",
        "sessionCapabilities": {"resume": False if scenario == "unsupported" else {}},
    }

    def update(kind, data, session="saved-session"):
        notice("session/update", {"sessionId": session, "update": {"sessionUpdate": kind, **data}})

    req = read()
    assert req["method"] == "initialize"
    response(req, {"protocolVersion": 1, "agentCapabilities": capabilities})
    if scenario == "unsupported":
        assert not sys.stdin.readline()
        sys.exit(0)

    req = read()
    assert req["method"] == ("session/load" if scenario == "load" else "session/resume")
    assert req["params"] == {"cwd": os.getcwd(), "mcpServers": [], "sessionId": "saved-session"}
    if scenario == "rejected":
        out({"jsonrpc": "2.0", "id": req["id"],
             "error": {"code": -32602, "message": "Saved session no longer exists"}})
    elif scenario == "wrong-session":
        response(req, {"sessionId": "unrelated-session"})
    elif scenario == "invalid-result":
        response(req, None)
    else:
        model = {"id": "model", "category": "model", "type": "select",
                 "currentValue": "old", "options": [{"value": "new"}]}
        update("agent_message_chunk", {"content": {"type": "text", "text": "old reply"}})
        update("agent_thought_chunk", {"content": {"type": "text", "text": "old thought"}})
        update("tool_call", {"toolCallId": "old-tool", "title": "Old tool"})
        # A valid reopen acknowledgment can omit the ID.
        response(req, {"configOptions": [model]})
        req = read()
        assert req["method"] == "session/set_config_option"
        assert req["params"] == {"sessionId": "saved-session", "configId": "model", "value": "new"}
        update("agent_message_chunk", {"content": {"type": "text", "text": "more replay"}})
        response(req, {"configOptions": [{**model, "currentValue": "new"}]})
        req = read()
        assert req["method"] == "session/prompt"
        assert req["params"] == {"sessionId": "saved-session", "prompt": [{"type": "text", "text": "follow up"}]}
        update("agent_message_chunk", {"content": {"type": "text", "text": "wrong reply"}}, "other-session")
        update("agent_thought_chunk", {"content": {"type": "text", "text": "new thought"}})
        update("agent_message_chunk", {"content": {"type": "text", "text": "new reply"}})
        response(req, {"stopReason": "end_turn"})
    assert not sys.stdin.readline()
elif provider == "acp" and os.environ.get("ACP_FX_MODEL_FIXTURE"):
    scenario = os.environ["ACP_FX_MODEL_FIXTURE"]

    def select(id, current, values):
        return {"id": id, "category": "model", "type": "select",
                "currentValue": current, "options": [{"value": value} for value in values]}

    options = [select("provider", "codex", ["gateway", "codex"]),
               select("model", "fixture-small", ["fixture-small", "codex"]),
               select("fast", "false", ["false", "true"])]
    req = read()
    assert req["method"] == "initialize"
    response(req, {"protocolVersion": 1})
    req = read()
    assert req["method"] == "session/new"
    response(req, {"sessionId": "fx-fixture", "configOptions": options})
    if scenario != "codex":
        assert not sys.stdin.readline()
        sys.exit(0)
    req = read()
    assert req["method"] == "session/set_config_option" and req["params"] == {
        "sessionId": "fx-fixture", "configId": "model", "value": "codex"}
    options[1]["currentValue"] = "codex"
    response(req, {"configOptions": options})
    req = read()
    assert req["method"] == "session/prompt"
    response(req, {"stopReason": "end_turn"})
elif provider == "acp" and os.environ.get("ACP_THINKING_SELECTOR_FIXTURE"):
    choice = os.environ["ACP_THINKING_SELECTOR_FIXTURE"]

    def select(id, current, values):
        return {"id": id, "category": "thought_level", "type": "select",
                "currentValue": current, "options": values}

    options = [
        select("thinking", "false", [{"value": "false"}, {"value": "true"}]),
        select("effort", "low", [{"name": "Levels", "options": [
            {"value": "low"}, {"value": "high"}, {"value": "false"}]}]),
    ]
    req = read()
    assert req["method"] == "initialize"
    response(req, {"protocolVersion": 1})
    req = read()
    assert req["method"] == "session/new"
    response(req, {"sessionId": "thinking-fixture", "configOptions": options})
    if choice == "unlisted":
        assert not sys.stdin.readline()
        sys.exit(0)
    req = read()
    index = 0 if choice == "true" else 1
    assert req["method"] == "session/set_config_option"
    assert req["params"] == {"sessionId": "thinking-fixture", "configId": options[index]["id"], "value": choice}
    options[index]["currentValue"] = choice
    response(req, {"configOptions": options})
    req = read()
    assert req["method"] == "session/prompt"
    response(req, {"stopReason": "end_turn"})
elif provider == "acp" and os.environ.get("ACP_BOOLEAN_FIXTURE"):
    scenario = os.environ["ACP_BOOLEAN_FIXTURE"]
    fast = {"type": "boolean", "id": "fast", "currentValue": False}
    other = {"type": "boolean", "id": "another", "currentValue": True}
    options = [fast, other]
    if scenario == "ambiguous":
        options.append({"type": "select", "id": "fast", "currentValue": "false"})
    if scenario == "bad-advertisement":
        fast["currentValue"] = "false"
    req = read()
    assert req["method"] == "initialize"
    response(req, {"protocolVersion": 1})
    req = read()
    assert req["method"] == "session/new"
    response(req, {"sessionId": "boolean-fixture", "configOptions": options})
    if scenario in ("ambiguous", "unadvertised", "bad-advertisement"):
        assert not sys.stdin.readline()
        sys.exit(0)
    else:
        req = read()
        assert req["method"] == "session/set_config_option"
        assert req["params"] == {"sessionId": "boolean-fixture", "configId": "fast",
                                 "type": "boolean", "value": True}
        if scenario == "rejected":
            out({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32602,"message":"private fixture detail"}})
        else:
            fast["currentValue"] = "true" if scenario == "bad-ack" else True
            response(req, {"configOptions": options})
        if scenario in ("bad-ack", "rejected"):
            assert not sys.stdin.readline()
            sys.exit(0)
        req = read()
        assert req["id"] > 10 and req["method"] == "session/set_config_option"
        assert req["params"] == {"sessionId": "boolean-fixture", "configId": "another",
                                 "type": "boolean", "value": False}
        other["currentValue"] = False
        if scenario == "invalidates-first":
            fast["currentValue"] = False
        response(req, {"configOptions": options})
        if scenario == "invalidates-first":
            assert not sys.stdin.readline()
            sys.exit(0)
        req = read()
        assert req["method"] == "session/prompt"
        response(req, {"stopReason": "end_turn"})
elif provider == "acp" and os.environ.get("ACP_SELECTION_FIXTURE"):
    scenario = os.environ["ACP_SELECTION_FIXTURE"]
    req = read()
    assert req["method"] == "initialize"
    response(req, {"protocolVersion": 1})
    req = read()
    assert req["method"] == "session/new"
    if scenario == "legacy":
        response(req, {"sessionId": "native", "models": {"currentModelId": "old", "availableModels": [{"modelId": "new"}]},
                       "modes": {"currentModeId": "edit", "availableModes": [{"id": "plan"}]}})
        for method, args in [("session/set_model", {"modelId":"new"}), ("session/set_mode", {"modeId":"plan"})]:
            req = read()
            assert req["method"] == method and req["params"] == {"sessionId": "native", **args}
            response(req, {})
    else:
        def option(id, category, current, available):
            return {"id": id, "category": category, "type": "select", "currentValue": current,
                    "options": [{"name": "Group", "options": [{"value": name} for name in available]}]}
        models = option("models", "model", "old", ["new"])
        modes = option("modes", "mode", "edit", ["plan"])
        thinking = option("thinking", "thought_level", "low", [])
        response(req, {"sessionId": "native", "configOptions": [models, modes, thinking]})
        req = read()
        assert req["method"] == "session/set_config_option" and req["params"]["configId"] == "models"
        if scenario == "rejected":
            out({"jsonrpc":"2.0", "id":req["id"], "error":{"code":-32602,"message":"Selection rejected"}})
            sys.stdin.readline()
            sys.exit(0)
        models["currentValue"] = "new"
        thinking = option("new-thinking", "thought_level", "low", ["high"])
        response(req, {"configOptions": [models, modes, thinking]})
        req = read()
        assert req["method"] == "session/set_config_option" and req["params"]["configId"] == "modes"
        modes["currentValue"] = "edit" if scenario == "did-not-apply" else "plan"
        response(req, {"configOptions": [models, modes, thinking]})
        if scenario == "did-not-apply":
            sys.stdin.readline()
            sys.exit(0)
        req = read()
        assert req["method"] == "session/set_config_option" and req["params"]["configId"] == "new-thinking"
        thinking["currentValue"] = "high"
        response(req, {"configOptions": [models, modes, thinking]})
    req = read()
    assert req["method"] == "session/prompt"
    notice("session/update", {"sessionId": "native", "update": {"sessionUpdate": "agent_message_chunk", "content": {"text": "selected"}}})
    response(req, {"stopReason": "end_turn"})
elif provider == "acp":
    req = read()
    assert req["method"] == "initialize"
    response(req, {"protocolVersion": 1, "agentCapabilities": {"loadSession": True,
                     "promptCapabilities": {"image": os.environ.get("ACP_IMAGES") == "yes"}}})
    req = read()
    assert req["method"] == "session/load" and req["params"]["sessionId"] == "existing"
    option = {"id": "available-models", "category": "model", "type": "select", "currentValue": "initial", "options": [{"value": "one"}, {"value": "initial"}]}
    response(req, {"configOptions": [option]})
    req = read()
    assert req["method"] == "session/set_config_option" and req["params"]["value"] == "one"
    response(req, {"configOptions": [{**option, "currentValue": "one"}]})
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
    if os.environ.get("THINKING_FIXTURE"):
        assert argv[argv.index("--effort") + 1] == "high"
    req = read()
    if "--permission-prompt-tool=stdio" in argv:
        assert req["type"] == "control_request" and req["request"]["subtype"] == "initialize"
        out({"type": "control_response", "response": {
            "subtype": "success", "request_id": req["request_id"], "response": {},
        }})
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
    if os.environ.get("THINKING_FIXTURE"):
        req = read()
        assert req["type"] == "set_thinking_level" and req["level"] == "high"
        out({"type": "response", "id": req["id"], "command": "set_thinking_level", "success": True})
        req = read()
        assert req["type"] == "get_state"
        selected = "low" if os.environ["THINKING_FIXTURE"] == "clamped" else "high"
        out({"type": "response", "id": req["id"], "command": "get_state", "success": True, "data": {"thinkingLevel": selected}})
        if selected == "low":
            assert not sys.stdin.readline()
            sys.exit(0)
    req = read()
    assert req["type"] == "prompt" and req["message"] == "hello"
    out({"type": "response", "id": req["id"], "command": "prompt", "success": True})
    out({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "hello"}})
    message = {"role": "assistant", "stopReason": "stop"}
    if os.environ.get("FIXTURE_USAGE"):
        message["usage"] = {"input": 100, "output": 20, "cacheRead": 30, "cacheWrite": 5, "totalTokens": 155}
    out({"type": "agent_end", "messages": [message]})
    if os.environ.get("FIXTURE_USAGE"):
        req = read()
        assert req["type"] == "get_session_stats"
        if provider == "omp":
            out({"type": "response", "id": req["id"], "command": "get_session_stats", "success": False})
            req = read()
            assert req["type"] == "get_state"
            out({"type": "response", "id": req["id"], "command": "get_state", "success": True, "data": {"contextUsage": {"tokens": 34, "contextWindow": 100000}}})
        else:
            out({"type": "response", "id": req["id"], "command": "get_session_stats", "success": True,
                 "data": {"tokens": {"input": 300, "output": 120, "cacheRead": 120, "total": 540}, "cost": 0.02, "contextUsage": {"tokens": 77, "contextWindow": 200000}}})
elif provider == "opencode":
    if argv[-1:] == ["--version"]:
        assert not any(arg == "--" or arg == "--server" or arg.startswith("--server=") for arg in argv[:-1]), argv
        assert "--agent" not in argv, argv
        print(os.environ.get("OPENCODE_VERSION_FIXTURE", "1.19.6"))
        sys.exit(0)
    if os.environ.get("OPENCODE_VERSION_FIXTURE") == "opencode v2.7.0":
        mode = os.environ.get("OPENCODE_EXPECT_MODE")
        assert argv == ["--standalone", "run", "--format", "json", *(["--agent", mode] if mode else []), "--session", "ses_saved",
                        "--model", "fixture/plain", "--", "--fixture-prompt"], argv
        assert os.environ["PWD"] == os.getcwd()
        sequence = os.environ.get("OPENCODE_SEQUENCE")
        if sequence:
            def step(kind, **fields):
                out({"type": kind, "sessionID": "ses_saved", "part": {"sessionID": "ses_saved", **fields}})
            step("step_start")
            step("text", text="earlier reply", time={"end": 10})
            if sequence != "new-tool":
                step("step_finish", id="prt_earlier", reason="stop", cost=0)
            if sequence == "new-tool":
                step("tool_use", state={"status": "running"})
            elif sequence == "new-incomplete-text":
                step("text", text="unfinished")
            elif sequence == "foreign-part":
                step("step_start")
                step("step_finish", id="prt_wrong", reason="stop", sessionID="ses_other")
            elif sequence == "tool-finish":
                step("step_finish", id="prt_tools", reason="tool-calls")
            elif sequence == "duplicate-finish":
                step("step_start")
                step("step_finish", id="prt_earlier", reason="stop", cost=0)
            else:
                step("step_start")
                if sequence == "new-success":
                    step("text", text="final reply", time={"end": 20})
                    step("step_finish", id="prt_final", reason="stop", cost=0)
            sys.exit(0)
        part = {"text": "v2 reply", "sessionID": "ses_saved"}
        if not os.environ.get("OPENCODE_INCOMPLETE_TEXT"):
            part["time"] = {"end": 100}
        out({"type": "text", "sessionID": "ses_saved", "part": part})
        sys.exit(0)
    scenario = os.environ.get("OPENCODE_VARIANT_FIXTURE")
    if scenario:
        import pathlib
        if argv[0] == "inventory-wrapper":
            assert argv[1:] == ["models", "--verbose"]
            with pathlib.Path("probes").open("a") as log:
                log.write("probe\n")
            if scenario == "stalled":
                import time
                time.sleep(30)
            for model, variants in [("with-variant", {"custom variant": {}}), ("other", {"low": {}})]:
                print(f"fixture/{model}")
                print(json.dumps({"id": model, "providerID": "fixture", "variants": variants}))
            sys.exit(0)
        prefix = ["run-wrapper", "run", "--format", "json", "--dir", os.getcwd()]
        model = ["--model", "fixture/with-variant"]
        prompt = ["--", "--fixture-prompt"]
        resume = ["--session", "oc123"]
        if argv == prefix + model + ["--variant=custom variant"] + prompt:
            choice = "explicit"
        elif argv == prefix + resume + model + ["--variant=custom variant"] + prompt:
            choice = "explicit-resume"
        else:
            assert argv == prefix + resume + model + prompt
            choice = "default"
        with pathlib.Path("prompts").open("a") as log:
            log.write(f"{choice}\n")
        out({"type": "text", "sessionID": "oc123", "part": {"text": "hello"}})
        out({"type": "step_finish", "sessionID": "oc123"})
        sys.exit(0)
    assert argv == ["run", "--format", "json", "--dir", os.getcwd(), "--", "hello"]
    out({"type": "step_start", "sessionID": "oc123"})
    if os.environ.get("OPENCODE_OPEN_QUESTION_FIXTURE"):
        from pathlib import Path
        import select
        import time

        out({"type": "tool_use", "sessionID": "oc123", "part": {
            "sessionID": "oc123", "tool": "question", "state": {"status": "running"},
        }})
        deadline = time.monotonic() + 3
        while not Path("finish-question").exists():
            assert time.monotonic() < deadline
            time.sleep(0.01)
        if select.select([sys.stdin], [], [], 0)[0]:
            assert os.read(sys.stdin.fileno(), 4096) == b"", "unexpected steering frame"
    if os.environ.get("FIXTURE_USAGE"):
        part = {"id": "s1", "cost": 0.01, "tokens": {"input": 20, "output": 3, "reasoning": 2, "cache": {"read": 50, "write": 1}}}
        for session in ["oc123", "oc123", "foreign"]:
            out({"type": "step_finish", "sessionID": session, "part": part})
        out({"type": "step_finish", "sessionID": "oc123", "part": {"id": "s2", "cost": 0.02, "tokens": {"input": 7, "output": 3}}})
    out({"type": "step_finish", "sessionID": "oc123"})
    out({"type": "text", "sessionID": "oc123", "part": {"text": "hello"}})
    out({"type": "step_finish", "sessionID": "oc123"})
else:
    sys.exit(23)
