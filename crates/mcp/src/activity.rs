//! MCP contracts for activity and mode. The daemon resolves IDs and authorizes requests.
use serde_json::{Value, json};

pub(super) fn handles(name: &str) -> bool {
    matches!(name, "get_agent_activity" | "set_agent_mode")
}

pub(super) fn definitions() -> Vec<Value> {
    let agent = json!({"type":"string","minLength":1,"maxLength":256,
        "description":"Agent ID or unique ID prefix."});
    vec![
        json!({
            "name":"get_agent_activity",
            "description":"Return recent agent timeline entries as a curated summary.",
            "inputSchema":{"type":"object","properties":{"agentId":agent,"limit":{"type":"number",
                "description":"Optional limit on the most recent activities. Paired reads take an integer from 1 to 100 (default 20)."},
                "serverId":super::workspaces::paired_selector_schema()},
                "required":["agentId"],"additionalProperties":false,
                "if":{"required":["serverId"]},
                "then":{"properties":{"limit":{"type":"integer","minimum":1,"maximum":100,"default":20}}}},
            "outputSchema":{"type":"object","properties":{"agentId":{"type":"string"},
                "updateCount":{"type":"integer"},"currentModeId":{"type":["string","null"]},
                "content":{"type":"string"},"serverId":{"type":"string"}},
                "required":["agentId","updateCount","currentModeId","content"]},
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":true},
        }),
        json!({
            "name":"set_agent_mode",
            "description":"Switch the agent's session mode.",
            "inputSchema":{"type":"object","properties":{"agentId":agent,"modeId":{"type":"string",
                "minLength":1,"maxLength":512}},"required":["agentId","modeId"],"additionalProperties":false},
            "outputSchema":{"type":"object","properties":{"success":{"type":"boolean"},
                "newMode":{"type":"string"}},"required":["success","newMode"]},
            "annotations":{"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false},
        }),
    ]
}

pub(super) fn prepare(name: &str, args: Value) -> Result<(&'static str, Value), &'static str> {
    let (field, rpc) = match name {
        "get_agent_activity" => ("limit", "agent.activity"),
        "set_agent_mode" => ("modeId", "agent.update"),
        _ => return Err("unknown tool"),
    };
    let object = args.as_object().ok_or("arguments must be an object")?;
    if object.keys().any(|key| key != "agentId" && key != field) {
        return Err("unknown tool argument");
    }
    let valid = |key: &str, max| {
        args[key]
            .as_str()
            .filter(|s| s.len() <= max && !s.trim().is_empty() && !s.chars().any(char::is_control))
    };
    let agent = valid("agentId", 256).ok_or("invalid agent ID")?.trim();
    let mut request = json!({"agentId":agent});
    if field == "modeId" {
        let mode = valid("modeId", 512).ok_or("invalid mode ID")?;
        if mode.trim() != mode {
            return Err("invalid mode ID");
        }
        request["settings"] = json!({"modeId":mode});
    } else if let Some(limit) = object.get(field) {
        if !limit.is_number() {
            return Err("invalid activity limit");
        }
        request["limit"] = limit.clone();
    }
    Ok((rpc, request))
}

pub(super) fn prepare_paired(args: Value) -> Result<(&'static str, Value), &'static str> {
    let (method, mut args) = prepare("get_agent_activity", args)?;
    let limit = match args.get("limit") {
        Some(value) => value
            .as_u64()
            .filter(|limit| (1..=100).contains(limit))
            .ok_or("limit must be an integer from 1 to 100")?,
        None => 20,
    };
    args["limit"] = json!(limit);
    Ok((method, args))
}
