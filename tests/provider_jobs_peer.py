#!/usr/bin/env python3
"""Emit synthetic Claude and OMP job rosters without executing any task."""
import json
import os
from pathlib import Path
import select
import sys
import time

PRIVATE = "fixture-private-provider-command"
NATIVE = "fixture-private-native-job"
LIVE = "Report fixture jobs"
QUIET = "Run next turn without jobs"
DROP = 6


def emit(**frame):
    print(json.dumps(frame), flush=True)


def read():
    line = sys.stdin.readline()
    return json.loads(line) if line else None


def shell(stage):
    return "Check fixture " + str(stage)


def roster(adapter, stage, session):
    command = "printf " + PRIVATE
    suffix = "replacement" if stage == 4 else "initial"
    if adapter == "claude":
        if stage == 0:
            emit(type="stream_event", session_id=session, event={
                "type": "content_block_start",
                "content_block": {"type": "tool_use", "id": "fixture-monitor-tool", "name": "Monitor",
                                  "input": {}},
            })
            emit(type="system", subtype="task_started", session_id=session,
                 task_id=NATIVE + "-monitor", tool_use_id="fixture-monitor-tool")
        tasks = [] if stage == 3 else [{
            "task_id": NATIVE + "-" + suffix, "task_type": "local_bash",
            "description": shell(stage), "command": command, "args": [PRIVATE],
        }]
        if stage < 3:
            tasks.extend([
                {"task_id": NATIVE + "-monitor", "task_type": "local_bash", "description": "Monitor fixture"},
                {"task_id": "fixture-subagent", "task_type": "local_agent", "description": "Child fixture"},
                {"task_id": "fixture-workflow", "task_type": "local_workflow", "description": "Workflow fixture"},
            ])
        emit(type="system", subtype="background_tasks_changed", session_id=session, tasks=tasks)
        return

    jobs = [
        {"id": NATIVE + "-" + suffix, "type": "bash", "label": command, "intent": shell(stage),
         "command": command, "args": [PRIVATE]},
        {"id": NATIVE + "-monitor", "type": "monitor", "label": "Monitor fixture"},
        {"id": "fixture-subagent", "type": "task", "label": "Child fixture"},
    ]
    emit(type="extension_ui_request", id="fixture-status-" + str(stage), method="setStatus",
         statusKey="paseo:background-work", statusText=json.dumps({"v": 1, "jobs": jobs}))


def controlled(root, adapter, session):
    marker = root / (adapter + ".stage")
    roster(adapter, 0, session)
    stage = 0
    deadline = time.monotonic() + 150
    while time.monotonic() < deadline:
        if marker.exists():
            next_stage = int(marker.read_text())
            if next_stage == 5:
                return "stop"
            if next_stage == DROP:
                # Close the streams mid-turn without a result or an agent_end frame.
                os._exit(73)
            if next_stage != stage:
                assert next_stage in (1, 2, 3, 4) and next_stage > stage
                stage = next_stage
                if adapter == "claude" and stage == 2:
                    roster(adapter, 3, session + "-foreign")
                roster(adapter, stage, session)
                if stage == 2:
                    roster(adapter, stage, session)
        if adapter != "omp":
            time.sleep(0.025)
            continue
        if select.select([sys.stdin], [], [], 0.025)[0]:
            control = read()
            if control is None:
                return None
            if control["type"] == "extension_ui_response":
                continue
            assert control["type"] == "abort", control
            reply(control)
            return "aborted"
    raise AssertionError("Fixture peer did not receive its next phase")


def reply(request, **data):
    emit(type="response", command=request["type"], id=request["id"], success=True, data=data)


def main(root, adapter, args):
    session = "fixture-" + adapter + "-jobs"
    if adapter == "claude":
        assert "--include-partial-messages" in args and "--permission-prompt-tool=stdio" in args
        init = read()
        assert init["type"] == "control_request" and init["request"]["subtype"] == "initialize"
        emit(type="control_response", response={
            "subtype": "success", "request_id": init["request_id"], "response": {},
        })
        prompt = read()["message"]["content"][0]["text"]
        assert prompt in (LIVE, QUIET)
        emit(type="system", subtype="init", session_id=session)
        if prompt == LIVE:
            controlled(root, adapter, session)
        emit(type="result", subtype="success", session_id=session, result="Fixture turn complete")
        return
    assert adapter == "omp" and args[:2] == ["--mode", "rpc-ui"], args
    while request := read():
        action = request["type"]
        if action == "get_state":
            reply(request, sessionId=session)
        elif action == "get_session_stats":
            reply(request, contextUsage={"tokens": 10, "contextWindow": 100})
        elif action == "extension_ui_response":
            pass
        elif action == "prompt":
            prompt = request["message"]
            assert prompt in (LIVE, QUIET)
            reply(request)
            stop = controlled(root, adapter, session) if prompt == LIVE else "stop"
            if stop is None:
                return
            emit(type="agent_end", messages=[{"role": "assistant", "stopReason": stop}])
        else:
            raise AssertionError(request)


if __name__ == "__main__":
    main(Path(sys.argv[1]), sys.argv[2], sys.argv[3:])
