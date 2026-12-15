use serde_json::{Value, json};

const ID_LIMIT: usize = 256;
const PROMPT_LIMIT: usize = 32 * 1024;
const BEHAVIORS: &[&str] = &["queue", "steer", "interrupt"];

const TOOLS: &[(&str, &str, &str, &str)] = &[
    (
        "send_agent_prompt",
        "mcp.agent.send",
        "Send agent prompt",
        "Send a prompt to an existing agent on this host. Returns a delivery receipt; use get_agent_status to check on the turn.",
    ),
    (
        "cancel_agent",
        "mcp.agent.cancel",
        "Cancel agent run",
        "Stop an agent's current turn and hold pending prompts so they can be reviewed and sent later.",
    ),
    (
        "kill_agent",
        "mcp.agent.close",
        "Kill agent",
        "Close an agent's current runtime and hold pending prompts. Its history remains available, and an explicit new prompt can resume it.",
    ),
    (
        "archive_agent",
        "mcp.agent.archive",
        "Archive agent",
        "Stop an active turn, hold pending prompts and move the agent to the archive. The transcript and pending prompts are retained.",
    ),
];

pub(super) fn handles(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool.0 == name)
}

pub(super) fn definitions() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|&(name, rpc, title, description)| {
            let send = rpc == "mcp.agent.send";
            let mut input = object(
                json!({"agentId":{"type":"string","minLength":1,"maxLength":ID_LIMIT,
                    "description":"Full agent ID or a unique ID prefix within the launch workspace."}}),
                &["agentId"],
            );
            let mut output = object(json!({"success":{"type":"boolean"}}), &["success"]);
            if send {
                input["properties"].as_object_mut().unwrap().extend(
                    json!({
                        "prompt":{"type":"string","minLength":1,"maxLength":PROMPT_LIMIT},
                        "activeTurnBehavior":{"enum":BEHAVIORS,"description":"While a turn runs: queue to wait, steer to deliver now (falling back to queue if the provider declines), interrupt to stop the turn first. Defaults to steer from an agent and interrupt from the host. An agent interrupt may be refused when earlier agent messages are waiting."},
                        "sessionMode":{"type":"string","description":"Changing session mode with a prompt is currently unsupported."},
                        "notifyOnFinish":{"type":"boolean","description":"Queue a completion notice for the calling agent. Defaults to true when called by an agent. Requires an agent launch context."}
                    }).as_object().unwrap().clone(),
                );
                input["required"] = json!(["agentId", "prompt"]);
                output["properties"].as_object_mut().unwrap().extend(
                    json!({
                        "disposition":{"enum":["turn_started","out_of_band","steered"]},
                        "deliveryStatus":{"const":"queued"},
                        "messageId":{"type":"string"},
                        "activeTurnBehavior":{"enum":BEHAVIORS},
                        "status":{"enum":["initializing","idle","running","error","closed"]},
                        "guidance":{"type":"string"}
                    }).as_object().unwrap().clone(),
                );
                output["required"] = json!(["success", "status"]);
            }
            json!({"name":name,"title":title,"description":description,"inputSchema":input,
                "outputSchema":output,"annotations":{"readOnlyHint":false,"destructiveHint":true,
                "openWorldHint":send}})
        })
        .collect()
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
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
    let send = rpc == "mcp.agent.send";
    for (key, value) in fields {
        match key.as_str() {
            "agentId" if value.as_str().is_some_and(valid_id) => {}
            "prompt"
                if send
                    && value.as_str().is_some_and(|p| {
                        !p.trim().is_empty() && p.len() <= PROMPT_LIMIT && !p.contains('\0')
                    }) => {}
            "activeTurnBehavior"
                if send && value.as_str().is_some_and(|b| BEHAVIORS.contains(&b)) => {}
            "sessionMode" if send => {
                return Err("sessionMode with send_agent_prompt is unsupported");
            }
            "notifyOnFinish" if send && value.is_boolean() => {
                if value == true && agent.is_none() {
                    return Err("completion notifications require a launch agent");
                }
            }
            _ => return Err("invalid agent action argument"),
        }
    }
    if !fields.contains_key("agentId") {
        return Err("agentId is required");
    }
    if send && !fields.contains_key("prompt") {
        return Err("prompt is required");
    }
    let mut request = json!({"args":args});
    for (field, id) in [("workspace", workspace), ("agent", agent)] {
        if let Some(id) = id {
            if !valid_id(id) {
                return Err("invalid agent action launch context");
            }
            request[field] = json!(id);
        }
    }
    Ok((rpc, request))
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= ID_LIMIT && !id.chars().any(char::is_control)
}
