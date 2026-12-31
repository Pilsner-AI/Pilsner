use serde_json::{Value, json};

const RPC: &str = "mcp.agent.create";
const ID_LIMIT: usize = 256;
const CHOICE_LIMIT: usize = 512;
const PROMPT_LIMIT: usize = 32 * 1024;

pub(super) fn handles(name: &str) -> bool {
    name == "create_agent"
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

pub(super) fn definitions() -> Vec<Value> {
    let choice = json!({"type":"string","minLength":1,"maxLength":CHOICE_LIMIT});
    let text = json!({"type":"string"});
    let modes = object(
        json!({"id":text,"label":text,"description":text}),
        &["id", "label"],
    );
    let settings = object(
        json!({
            "modeId":choice,
            "thinkingOptionId":choice,
            "systemPrompt":{
                "type":"string","minLength":1,"maxLength":PROMPT_LIMIT,
                "description":"Custom instructions for the new agent. Available with Codex providers. Limited to 32 KiB of UTF-8."
            },
            "features":{"type":"object","description":"Native feature values advertised by inspect_provider."}
        }),
        &[],
    );
    vec![json!({
        "name":"create_agent","title":"Create agent",
        "description":"Create a local agent and start its first prompt. Agent sessions create a child in their launch workspace by default. A host owner may grant this launch child creation in one named target workspace. Without a launch workspace, omit workspaceId to create a workspace at the current directory. Use list_models and inspect_provider for supported provider/model pairs and settings. Monitor get_agent_status or get_agent_activity. For blocked children in this workspace check list_pending_permissions. When Swarm parent review is enabled, also check list_swarm_parent_reviews. Leave decisions requiring private context to the operator.",
        "inputSchema":object(json!({
            "workspaceId":{"type":"string","minLength":1,"maxLength":ID_LIMIT},
            "title":{"type":"string","minLength":1,"maxLength":60},
            "provider":{"type":"string","minLength":3,"maxLength":CHOICE_LIMIT * 2 + 1,
                "description":"Provider/model pair, for example codex/gpt-5.4."},
            "initialPrompt":{"type":"string","minLength":1,"maxLength":PROMPT_LIMIT},
            "labels":{"type":"object","additionalProperties":{"type":"string"}},
            "settings":settings,
            "background":{"type":"boolean","description":"Defaults to the caller agent's visibility."},
            "notifyOnFinish":{"type":"boolean",
                "description":"Queue a completion notice for the calling agent. Defaults to true when called by an agent. Requires an agent launch context."}
        }), &["title","provider","initialPrompt"]),
        "outputSchema":object(json!({
            "agentId":text,"type":text,
            "status":{"enum":["initializing","idle","running","error","closed"]},
            "cwd":text,"workspaceId":text,"parentAgentId":{"type":["string","null"]},"currentModeId":{"type":["string","null"]},
            "availableModes":{"type":"array","items":modes},"guidance":text
        }), &["agentId","type","status","cwd","currentModeId","availableModes"]),
        "annotations":{"readOnlyHint":false,"destructiveHint":false,
            "idempotentHint":false,"openWorldHint":true}
    })]
}

pub(super) fn prepare(
    mut args: Value,
    workspace: Option<&str>,
    agent: Option<&str>,
) -> Result<(&'static str, Value), &'static str> {
    let fields = args.as_object().ok_or("arguments must be an object")?;
    for (field, value) in fields {
        let valid = match field.as_str() {
            "title" => value.as_str().is_some_and(|v| {
                !v.trim().is_empty() && v.trim().encode_utf16().count() <= 60 && !v.contains('\0')
            }),
            "provider" => value
                .as_str()
                .and_then(|v| v.trim().split_once('/'))
                .is_some_and(|(id, model)| {
                    bounded(id.trim(), CHOICE_LIMIT) && bounded(model.trim(), CHOICE_LIMIT)
                }),
            "initialPrompt" => valid_prompt(value),
            "workspaceId" => value.as_str().is_some_and(|v| bounded(v, ID_LIMIT)),
            "settings" => value.as_object().is_some_and(|settings| {
                settings.iter().all(|(field, value)| match field.as_str() {
                    "modeId" | "thinkingOptionId" => {
                        value.as_str().is_some_and(|v| bounded(v, CHOICE_LIMIT))
                    }
                    "features" => value.is_object(),
                    "systemPrompt" => valid_prompt(value),
                    _ => false,
                })
            }),
            "labels" => value
                .as_object()
                .is_some_and(|labels| labels.values().all(Value::is_string)),
            "background" => value.is_boolean(),
            "notifyOnFinish" => {
                if value == true && agent.is_none() {
                    return Err("completion notifications require a launch agent");
                }
                value.is_boolean()
            }
            "worktreeName" | "branchName" | "baseBranch" | "refName" | "githubPrNumber" => {
                return Err("create_agent worktree placement is unsupported; use workspaceId");
            }
            _ => return Err("unknown create_agent argument"),
        };
        if !valid {
            return Err(match field.as_str() {
                "notifyOnFinish" => "invalid notifyOnFinish flag",
                "settings" if value.get("systemPrompt").is_some_and(|v| !valid_prompt(v)) => {
                    "invalid create_agent systemPrompt"
                }
                _ => "invalid create_agent argument",
            });
        }
    }
    if !["title", "provider", "initialPrompt"]
        .iter()
        .all(|field| fields.contains_key(*field))
    {
        return Err("title, provider/model, and initialPrompt are required");
    }
    if let Some(Value::String(text)) = args.pointer_mut("/settings/systemPrompt") {
        *text = text.trim().to_owned();
    }
    let mut request = json!({"args":args});
    for (field, id) in [("workspace", workspace), ("agent", agent)] {
        if let Some(id) = id {
            if !bounded(id, ID_LIMIT) {
                return Err("invalid create_agent launch context");
            }
            request[field] = json!(id);
        }
    }
    if workspace.is_none() && agent.is_none() && !request["args"]["workspaceId"].is_string() {
        let cwd = std::env::current_dir().map_err(|_| "could not resolve MCP working directory")?;
        let cwd = cwd.to_str().ok_or("invalid MCP working directory")?;
        if cwd.len() > 4096 {
            return Err("invalid MCP working directory");
        }
        request["cwd"] = json!(cwd);
    }
    Ok((RPC, request))
}

fn valid_prompt(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|v| !v.trim().is_empty() && v.len() <= PROMPT_LIMIT && !v.contains('\0'))
}

fn bounded(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= limit
        && !value.chars().any(char::is_control)
}
