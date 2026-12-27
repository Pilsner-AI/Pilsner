#!/usr/bin/env python3
"""Check a real provider child's parent binding from a password observer."""

import json
import sys
from pathlib import Path

from mcp_voice_journey import Wire


listen, password_path, parent, wrong_parent, marker = sys.argv[1:]
auth = {"kind": "password", "password": Path(password_path).read_text().strip()}
with Wire(listen, None, "claude-child-observer", auth=auth,
          extra_capabilities={"provider_subagents": True, "projected_subagent_timeline": True}) as wire:
    wire.send("agent.provider_subagents.list.request", requestId="children", parentAgentId=parent)
    children = wire.receive("agent.provider_subagents.list.response", "children")["subagents"]
    child, = children
    assert child["parentAgentId"] == parent
    assert child["provider"] == "claude" and child["status"] == "completed"
    for target in (parent, wrong_parent):
        wire.send("agent.provider_subagents.timeline.get.request", requestId=target,
                  parentAgentId=target, subagentId=child["id"], direction="tail", limit=32)
        reply = wire.receive("agent.provider_subagents.timeline.get.response", target)
        if target == parent:
            assert reply["error"] is None and marker in json.dumps(reply["rows"])
        else:
            assert reply["error"] and reply["rows"] == []
            assert marker not in json.dumps(reply)
