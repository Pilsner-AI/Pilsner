use serde_json::{Map, Value, json};

const MAX_ID: usize = 256;
const MAX_SERVER_ID: usize = 128;
const MAX_TITLE: usize = 256;
const MAX_PATH: usize = 4096;
const MAX_QUERY: usize = 1024;
const MAX_ENTRIES: usize = 64;
const MAX_KEY: usize = 128;
const MAX_LABEL_VALUE: usize = 256;
const MAX_METADATA_BYTES: usize = 16 * 1024;
const MAX_METADATA_DEPTH: usize = 12;
const AGENT_STATUSES: [&str; 5] = ["initializing", "idle", "running", "error", "closed"];

pub(super) fn allows_paired(name: &str) -> bool {
    matches!(
        name,
        "list_agents"
            | "list_workspaces"
            | "inspect_workspace"
            | "get_agent_status"
            | "get_agent_activity"
    )
}

pub(super) fn valid_paired_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SERVER_ID
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(super) fn paired_selector_schema() -> Value {
    json!({
        "type":"string","minLength":1,"maxLength":MAX_SERVER_ID,
        "pattern":"^[A-Za-z0-9_-]{1,128}$",
        "description":"Exact paired host ID from list_hosts. Host-level calls only. Remote inspection requires the full workspace or agent ID."
    })
}

pub(super) fn definitions() -> Vec<Value> {
    let text = |max| json!({"type":"string","maxLength":max,"minLength":1});
    let workspace_id = || {
        let mut schema = text(MAX_ID);
        schema["description"] = json!(
            "Workspace ID; omit to use the workspace supplied by the trusted launch context."
        );
        schema
    };
    vec![
        definition(
            "list_workspaces",
            "List active workspaces, optionally filtered by search text, project, or directory.",
            json!({
                "query":{"type":"string","maxLength":MAX_QUERY},
                "projectId":text(MAX_ID),
                "cwd":text(MAX_PATH),
                "includeBackground":{"type":"boolean","default":false},
                "limit":{"type":"integer","minimum":1,"maximum":100,"default":20}
            }),
            &[],
            &[],
            true,
        ),
        definition(
            "list_agents",
            "Find recent agent summaries by search terms, workspace, directory, lifecycle or exact labels.",
            json!({
                "query":{"type":"string","maxLength":MAX_QUERY},
                "workspaceId":text(MAX_ID),
                "cwd":text(MAX_PATH),
                "statuses":{"type":"array","maxItems":AGENT_STATUSES.len(),"items":{"enum":AGENT_STATUSES}},
                "labels":{"type":"object","maxProperties":MAX_ENTRIES,
                          "additionalProperties":{"type":"string","maxLength":MAX_LABEL_VALUE}},
                "includeArchived":{"type":"boolean","default":false},
                "includeBackground":{"type":"boolean","default":false},
                "limit":{"type":"integer","minimum":1,"maximum":100,"default":20}
            }),
            &[],
            &[],
            true,
        ),
        definition(
            "inspect_workspace",
            "Inspect an active workspace, including its title, labels, metadata, and status.",
            json!({"workspaceId":workspace_id()}),
            &[],
            &[],
            true,
        ),
        definition(
            "rename_workspace",
            "Set a workspace's displayed title.",
            json!({"workspaceId":workspace_id(),"title":text(MAX_TITLE)}),
            &["title"],
            &[],
            false,
        ),
        definition(
            "update_workspace",
            "Update an active workspace's title or metadata. A null title restores the derived name. Metadata keys replace values; null removes a key.",
            json!({
                "workspaceId":workspace_id(),
                "title":{"anyOf":[text(MAX_TITLE),{"type":"null"}]},
                "metadata":{"type":"object","maxProperties":MAX_ENTRIES,"additionalProperties":true}
            }),
            &[],
            &["title", "metadata"],
            false,
        ),
        definition(
            "get_agent_status",
            "Read the lifecycle, current snapshot, and pending permissions for an agent by ID or unique ID prefix.",
            json!({"agentId":text(MAX_ID)}),
            &["agentId"],
            &[],
            true,
        ),
        definition(
            "update_agent",
            "Update an agent's name, labels and runtime settings together. Change settings between turns; null clears a model or thinking override.",
            json!({
                "agentId":text(MAX_ID),
                "name":text(MAX_TITLE),
                "labels":{"type":"object","maxProperties":MAX_ENTRIES,
                          "additionalProperties":{"type":"string","maxLength":MAX_LABEL_VALUE}},
                "settings":{"type":"object","additionalProperties":false,"minProperties":1,
                    "properties":{
                        "modeId":text(512),
                        "model":{"anyOf":[text(512),{"type":"null"}]},
                        "thinkingOptionId":{"anyOf":[text(512),{"type":"null"}]},
                        "features":{"type":"object","maxProperties":MAX_ENTRIES,"additionalProperties":true}
                    }}
            }),
            &["agentId"],
            &["name", "labels", "settings"],
            false,
        ),
    ]
}

fn definition(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
    one_of: &[&str],
    read_only: bool,
) -> Value {
    let paired = allows_paired(name);
    let mut schema = json!({
        "type":"object","properties":properties,"required":required,"additionalProperties":false
    });
    if paired {
        schema["properties"]["serverId"] = paired_selector_schema();
    }
    if !one_of.is_empty() {
        schema["anyOf"] = Value::Array(
            one_of
                .iter()
                .map(|field| json!({"required":[field]}))
                .collect(),
        );
    }
    json!({
        "name":name,"description":description,"inputSchema":schema,
        "annotations":{"readOnlyHint":read_only,"destructiveHint":false,"openWorldHint":paired}
    })
}

pub(super) fn prepare(name: &str, mut args: Value) -> Result<(&'static str, Value), &'static str> {
    let object = args.as_object_mut().ok_or("arguments must be an object")?;
    let (rpc, allowed): (_, &[&str]) = match name {
        "list_workspaces" => (
            "workspace.discover",
            &["query", "projectId", "cwd", "includeBackground", "limit"],
        ),
        "list_agents" => (
            "agent.discover",
            &[
                "query",
                "workspaceId",
                "cwd",
                "statuses",
                "labels",
                "includeArchived",
                "includeBackground",
                "limit",
            ],
        ),
        "inspect_workspace" => ("workspace.inspect", &["workspaceId"]),
        "rename_workspace" => ("workspace.update", &["workspaceId", "title"]),
        "update_workspace" => ("workspace.update", &["workspaceId", "title", "metadata"]),
        "get_agent_status" => ("agent.status", &["agentId"]),
        "update_agent" => ("agent.update", &["agentId", "name", "labels", "settings"]),
        _ => return Err("unknown tool"),
    };
    if object
        .keys()
        .any(|field| !allowed.contains(&field.as_str()))
    {
        return Err("unknown tool argument");
    }
    normalize_text(object, "workspaceId", MAX_ID, false, false)?;
    normalize_text(
        object,
        "agentId",
        MAX_ID,
        matches!(name, "get_agent_status" | "update_agent"),
        false,
    )?;
    match name {
        "list_workspaces" | "list_agents" => {
            normalize_text(object, "query", MAX_QUERY, false, true)?;
            normalize_text(object, "projectId", MAX_ID, false, false)?;
            normalize_text(object, "cwd", MAX_PATH, false, false)?;
            if object
                .get("includeBackground")
                .is_some_and(|v| !v.is_boolean())
            {
                return Err("includeBackground must be a boolean");
            }
            if object
                .get("limit")
                .is_some_and(|v| !v.as_u64().is_some_and(|n| (1..=100).contains(&n)))
            {
                return Err("limit must be an integer from 1 to 100");
            }
            object.entry("includeBackground").or_insert(json!(false));
            object.entry("limit").or_insert(json!(20));
            if name == "list_agents" {
                if object
                    .get("includeArchived")
                    .is_some_and(|v| !v.is_boolean())
                {
                    return Err("includeArchived must be a boolean");
                }
                if let Some(statuses) = object.get("statuses") {
                    let statuses = statuses.as_array().ok_or("invalid agent statuses")?;
                    if statuses.len() > AGENT_STATUSES.len()
                        || statuses
                            .iter()
                            .any(|v| !v.as_str().is_some_and(|s| AGENT_STATUSES.contains(&s)))
                    {
                        return Err("invalid agent statuses");
                    }
                }
                object.entry("includeArchived").or_insert(json!(false));
            }
        }
        "rename_workspace" => normalize_text(object, "title", MAX_TITLE, true, false)?,
        "update_workspace" => {
            if !object.contains_key("title") && !object.contains_key("metadata") {
                return Err("specify a title or metadata update");
            }
            if !object.get("title").is_some_and(Value::is_null) {
                normalize_text(object, "title", MAX_TITLE, false, false)?;
            }
            if let Some(metadata) = object.get("metadata") {
                let mut budget = MAX_METADATA_BYTES;
                if !metadata.is_object()
                    || !valid_metadata(metadata, 0, &mut budget)
                    || serde_json::to_vec(metadata)
                        .map_err(|_| "invalid metadata patch")?
                        .len()
                        > MAX_METADATA_BYTES
                {
                    return Err("invalid metadata patch");
                }
            }
        }
        "update_agent" => {
            if let Some(settings) = object.get("settings") {
                validate_settings(settings)?;
            } else if !object.contains_key("name") && !object.contains_key("labels") {
                return Err("specify an agent name, labels or settings");
            }
            normalize_text(object, "name", MAX_TITLE, false, false)?;
        }
        _ => {}
    }
    if let Some(labels) = object.get("labels") {
        let labels = labels
            .as_object()
            .ok_or("labels must be a map of strings")?;
        if labels.len() > MAX_ENTRIES
            || labels.iter().any(|(key, value)| {
                !valid_key(key)
                    || !value
                        .as_str()
                        .is_some_and(|s| safe_text(s, MAX_LABEL_VALUE))
            })
        {
            return Err("invalid agent labels");
        }
    }
    Ok((rpc, args))
}

pub(super) fn prepare_paired(
    name: &str,
    mut input: Value,
) -> Result<(&'static str, Value), &'static str> {
    let selector = input
        .as_object_mut()
        .and_then(|args| args.remove("serverId"))
        .ok_or("serverId is required for a paired host read")?;
    let server_id = selector
        .as_str()
        .filter(|id| valid_paired_id(id))
        .ok_or("invalid serverId")?;
    if input.get("archived").is_some() || input.get("labels").is_some() {
        return Err("paired host reads do not support archived or label filters");
    }
    for key in ["agentId", "workspaceId"] {
        if input
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|id| id.trim() != id)
        {
            return Err("paired host reads require an exact resource ID");
        }
    }
    let (method, args) = if name == "get_agent_activity" {
        super::activity::prepare_paired(input)?
    } else {
        prepare(name, input)?
    };
    if args["includeArchived"] == true || args["includeBackground"] == true {
        return Err("paired host reads are limited to active foreground records");
    }
    if method == "workspace.inspect" && args.get("workspaceId").is_none() {
        return Err("workspaceId is required for a paired host read");
    }
    Ok((
        "mcp.host.read",
        json!({"serverId":server_id,"method":method,"args":args}),
    ))
}

fn validate_settings(settings: &Value) -> Result<(), &'static str> {
    let fields = settings
        .as_object()
        .filter(|m| !m.is_empty())
        .ok_or("expected agent settings")?;
    for (key, value) in fields {
        match key.as_str() {
            "model" | "thinkingOptionId" if value.is_null() => {}
            "model" | "modeId" | "thinkingOptionId"
                if value.as_str().is_some_and(|s| {
                    !s.is_empty()
                        && s.len() <= 512
                        && s.trim() == s
                        && !s.chars().any(char::is_control)
                }) => {}
            "features"
                if value.is_object()
                    && valid_metadata(value, 0, &mut { MAX_METADATA_BYTES })
                    && serde_json::to_vec(value)
                        .is_ok_and(|bytes| bytes.len() <= MAX_METADATA_BYTES) => {}
            _ => return Err("invalid or unknown agent setting"),
        }
    }
    Ok(())
}

fn normalize_text(
    object: &mut Map<String, Value>,
    key: &str,
    max: usize,
    required: bool,
    allow_empty: bool,
) -> Result<(), &'static str> {
    if let Some(value) = object.get_mut(key) {
        let text = value
            .as_str()
            .filter(|s| safe_text(s, max))
            .ok_or("invalid tool text argument")?
            .trim();
        if !allow_empty && text.is_empty() {
            return Err("invalid empty tool argument");
        }
        *value = json!(text);
    } else if required {
        return Err("missing required tool argument");
    }
    Ok(())
}

fn safe_text(text: &str, max: usize) -> bool {
    text.len() <= max && !text.contains('\0')
}

fn valid_key(key: &str) -> bool {
    !key.trim().is_empty() && key.len() <= MAX_KEY && !key.chars().any(char::is_control)
}

fn valid_metadata(value: &Value, depth: usize, budget: &mut usize) -> bool {
    if depth > MAX_METADATA_DEPTH {
        return false;
    }
    // Bound traversal and accumulated string bytes before serializing for the exact wire limit.
    let cost = match value {
        Value::String(text) if !text.contains('\0') => text.len().saturating_add(2),
        Value::String(_) => return false,
        _ => 1,
    };
    let Some(next) = budget.checked_sub(cost) else {
        return false;
    };
    *budget = next;
    match value {
        Value::Array(values) => values
            .iter()
            .all(|value| valid_metadata(value, depth + 1, budget)),
        Value::Object(map) => {
            map.len() <= MAX_ENTRIES
                && map.iter().all(|(key, value)| {
                    if !valid_key(key) {
                        return false;
                    }
                    let Some(next) = budget.checked_sub(key.len() + 2) else {
                        return false;
                    };
                    *budget = next;
                    valid_metadata(value, depth + 1, budget)
                })
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_arguments_route_to_only_the_pinned_host_methods() {
        for (tool, input, expected, normalized) in [
            (
                "list_workspaces",
                json!({"query":"  orchard "}),
                "workspace.discover",
                json!({"query":"orchard","includeBackground":false,"limit":20}),
            ),
            (
                "inspect_workspace",
                json!({}),
                "workspace.inspect",
                json!({}),
            ),
            (
                "rename_workspace",
                json!({"workspaceId":" ws_1 ","title":" New title "}),
                "workspace.update",
                json!({"workspaceId":"ws_1","title":"New title"}),
            ),
            (
                "update_workspace",
                json!({"title":null,"metadata":{"notes":null,"issues":[{"id":1}]}}),
                "workspace.update",
                json!({"title":null,"metadata":{"notes":null,"issues":[{"id":1}]}}),
            ),
            (
                "get_agent_status",
                json!({"agentId":" agt_1 "}),
                "agent.status",
                json!({"agentId":"agt_1"}),
            ),
            (
                "update_agent",
                json!({"agentId":"agt_1","name":" Review ","labels":{"stage":"review"}}),
                "agent.update",
                json!({"agentId":"agt_1","name":"Review","labels":{"stage":"review"}}),
            ),
        ] {
            assert_eq!(prepare(tool, input), Ok((expected, normalized)), "{tool}");
        }
    }

    #[test]
    fn rejects_partial_edits_invalid_maps_and_routing_overrides() {
        for (tool, bad) in [
            ("inspect_workspace", json!({"workspaceId":null})),
            ("inspect_workspace", json!({"host":"elsewhere"})),
            ("list_workspaces", json!({"limit":101})),
            ("list_workspaces", json!({"includeBackground":"true"})),
            ("rename_workspace", json!({"title":"  "})),
            ("rename_workspace", json!({"title":null})),
            ("update_workspace", json!({"workspaceId":"ws_1"})),
            ("update_workspace", json!({"title":"Good","metadata":[]})),
            (
                "update_workspace",
                json!({"metadata":{"notes":"x".repeat(MAX_METADATA_BYTES)}}),
            ),
            ("update_workspace", json!({"metadata":{"notes":"\0"}})),
            (
                "update_agent",
                json!({"agentId":"agt_1","name":"Accepted otherwise","settings":{"modeId":null}}),
            ),
            (
                "update_agent",
                json!({"agentId":"agt_1","settings":{"provider":"pi"}}),
            ),
            (
                "update_agent",
                json!({"agentId":"agt_1","settings":{"features":[]}}),
            ),
            (
                "update_agent",
                json!({"agentId":"agt_1","settings":{"model":"  "}}),
            ),
            ("update_agent", json!({"agentId":"agt_1","settings":{}})),
            (
                "update_agent",
                json!({"agentId":"agt_1","callerAgentId":"other","settings":{"model":null}}),
            ),
            (
                "update_agent",
                json!({"agentId":"agt_1","labels":{"stage":null}}),
            ),
            ("update_agent", json!({"agentId":"agt_1"})),
            ("get_agent_status", json!({"agentId":""})),
            (
                "get_agent_status",
                json!({"agentId":"agt_1","rpc":"anything"}),
            ),
        ] {
            assert!(prepare(tool, bad).is_err(), "{tool}");
        }
        let mut nested = json!("end");
        for _ in 0..=MAX_METADATA_DEPTH {
            nested = json!([nested]);
        }
        assert!(prepare("update_workspace", json!({"metadata":{"nested":nested}})).is_err());
    }

    #[test]
    fn definitions_allow_nullable_settings_without_caller_selected_rpc() {
        let tools = definitions();
        assert_eq!(tools.len(), 7);
        let update = tools
            .iter()
            .find(|tool| tool["name"] == "update_agent")
            .unwrap();
        assert_eq!(update["inputSchema"]["required"], json!(["agentId"]));
        assert_eq!(update["inputSchema"]["additionalProperties"], false);
        let schema = &update["inputSchema"]["properties"]["settings"];
        assert_eq!(schema["additionalProperties"], false);
        let clear = json!({"agentId":"agt_1","settings":{"model":null,"thinkingOptionId":null,"features":{"plan_mode":null}}});
        assert_eq!(
            prepare("update_agent", clear.clone()),
            Ok(("agent.update", clear))
        );
        assert!(update["inputSchema"]["properties"].get("rpc").is_none());
    }
}
