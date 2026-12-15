use serde_json::{Value, json};

const CWD_LIMIT: usize = 4096;
const NAME_LIMIT: usize = 128;
const ID_LIMIT: usize = 128;
const KEYS_LIMIT: usize = 16 * 1024;

const TOOLS: &[(&str, &str, &str, &str)] = &[
    (
        "list_terminals",
        "mcp.terminal.list",
        "List terminals",
        "List terminals for a working directory, or across the directories available to this session.",
    ),
    (
        "create_terminal",
        "mcp.terminal.create",
        "Create terminal",
        "Open the host's default shell in a workspace directory.",
    ),
    (
        "kill_terminal",
        "mcp.terminal.kill",
        "Kill terminal",
        "Close an existing terminal session.",
    ),
    (
        "capture_terminal",
        "mcp.terminal.capture",
        "Capture terminal",
        "Capture terminal text. Start and end are inclusive; negative indices count from the end.",
    ),
    (
        "send_terminal_keys",
        "mcp.terminal.keys",
        "Send terminal keys",
        "Send text or a key token: Enter, Tab, Escape, Space, BSpace, arrows, Home, End, Insert, Delete, PageUp, PageDown, or F1-F12. Combine C-, M-, and S- prefixes, or set literal=true to send text unchanged.",
    ),
];

pub(super) fn handles(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool.0 == name)
}

pub(super) fn definitions() -> Vec<Value> {
    let summary = object(
        json!({"id":{"type":"string"},"name":{"type":"string"},"cwd":{"type":"string"}}),
        &["id", "name", "cwd"],
    );
    let cwd = json!({"type":"string","maxLength":CWD_LIMIT,
        "description":"Working directory. Defaults to the launch workspace or agent directory."});
    let terminal_id = json!({"type":"string","minLength":1,"maxLength":ID_LIMIT});
    TOOLS.iter().map(|&(name, rpc, title, description)| {
        let (input, output) = match rpc {
            "mcp.terminal.list" => (
                object(json!({"cwd":cwd,"all":{"type":"boolean"}}), &[]),
                object(json!({"terminals":{"type":"array","items":summary}}), &["terminals"]),
            ),
            "mcp.terminal.create" => (
                object(json!({"cwd":cwd,"name":{"type":"string","maxLength":NAME_LIMIT}}), &[]),
                summary.clone(),
            ),
            "mcp.terminal.capture" => (
                object(json!({"terminalId":terminal_id,"start":{"type":"number"},"end":{"type":"number"},
                    "scrollback":{"type":"boolean"},"stripAnsi":{"type":"boolean","default":true}}), &["terminalId"]),
                object(json!({"terminalId":{"type":"string"},"lines":{"type":"array","items":{"type":"string"}},
                    "totalLines":{"type":"integer","minimum":0}}), &["terminalId","lines","totalLines"]),
            ),
            "mcp.terminal.keys" => (
                object(json!({"terminalId":terminal_id,"keys":{"type":"string","maxLength":KEYS_LIMIT},
                    "literal":{"type":"boolean"}}), &["terminalId","keys"]),
                success(),
            ),
            _ => (object(json!({"terminalId":terminal_id}), &["terminalId"]), success()),
        };
        json!({"name":name,"title":title,"description":description,"inputSchema":input,"outputSchema":output,
            "annotations":{"readOnlyHint":matches!(rpc,"mcp.terminal.list"|"mcp.terminal.capture"),
            "destructiveHint":matches!(rpc,"mcp.terminal.kill"|"mcp.terminal.keys"),
            "openWorldHint":matches!(rpc,"mcp.terminal.create"|"mcp.terminal.keys")}})
    }).collect()
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

fn success() -> Value {
    object(json!({"success":{"type":"boolean"}}), &["success"])
}

pub(super) fn prepare(
    name: &str,
    args: Value,
    workspace: Option<&str>,
    agent: Option<&str>,
) -> Result<(&'static str, Value), &'static str> {
    let &(_, rpc, _, _) = TOOLS
        .iter()
        .find(|tool| tool.0 == name)
        .ok_or("unknown tool")?;
    let fields = args.as_object().ok_or("arguments must be an object")?;
    let allowed: &[&str] = match rpc {
        "mcp.terminal.list" => &["cwd", "all"],
        "mcp.terminal.create" => &["cwd", "name"],
        "mcp.terminal.capture" => &["terminalId", "start", "end", "scrollback", "stripAnsi"],
        "mcp.terminal.keys" => &["terminalId", "keys", "literal"],
        _ => &["terminalId"],
    };
    for (key, value) in fields {
        if !allowed.contains(&key.as_str()) {
            return Err("unknown terminal tool argument");
        }
        let valid = match key.as_str() {
            "cwd" => bounded(value, CWD_LIMIT, false),
            "name" => bounded(value, NAME_LIMIT, false),
            "terminalId" => {
                bounded(value, ID_LIMIT, false)
                    && value.as_str().is_some_and(|id| !id.trim().is_empty())
            }
            "keys" => bounded(value, KEYS_LIMIT, true),
            "start" | "end" => value.as_f64().is_some_and(|n| n.fract() == 0.0),
            _ => value.is_boolean(),
        };
        if !valid {
            return Err("invalid terminal tool argument");
        }
    }
    if allowed.contains(&"terminalId") && !fields.contains_key("terminalId") {
        return Err("terminalId is required");
    }
    if rpc == "mcp.terminal.keys" && !fields.contains_key("keys") {
        return Err("keys are required");
    }
    if workspace.is_none()
        && agent.is_none()
        && args["all"] != true
        && !args["cwd"]
            .as_str()
            .is_some_and(|cwd| !cwd.trim().is_empty())
        && matches!(rpc, "mcp.terminal.list" | "mcp.terminal.create")
    {
        return Err("cwd is required without a launch workspace or agent");
    }
    let mut request = json!({"args":args});
    for (field, id) in [("workspace", workspace), ("agent", agent)] {
        if let Some(id) = id {
            if id.trim().is_empty() || !bounded(&json!(id), ID_LIMIT, false) {
                return Err("invalid terminal launch context");
            }
            request[field] = json!(id);
        }
    }
    Ok((rpc, request))
}

fn bounded(value: &Value, limit: usize, controls: bool) -> bool {
    value.as_str().is_some_and(|text| {
        text.len() <= limit && (controls || !text.chars().any(char::is_control))
    })
}
