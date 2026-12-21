use serde_json::{Value, json};

const ID_LIMIT: usize = 256;
const MODE_ID_LIMIT: usize = 512;
const PROMPT_LIMIT: usize = 32 * 1024;
const PAIRED_PROMPT_LIMIT: usize = 12 * 1024;
const BEHAVIORS: &[&str] = &["queue", "steer", "interrupt"];

const TOOLS: &[(&str, &str, &str, &str)] = &[
    (
        "send_agent_prompt",
        "mcp.agent.send",
        "Send agent prompt",
        "Send a prompt to an existing agent. With an exact paired serverId and Interact access, explicitly queue the prompt using a retry key. Returns a delivery receipt; use get_agent_status to check on the turn.",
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
                        "sessionMode":{"type":"string","minLength":1,"maxLength":MODE_ID_LIMIT,"description":"Mode ID to apply when the prompt starts. Calls from an agent can request the recipient's current mode or a transition the owner has allowed."},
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
                input["properties"]["serverId"] = super::workspaces::paired_selector_schema();
                input["if"] = json!({"required":["serverId"]});
                input["then"] = json!({
                    "required":["idempotencyKey","activeTurnBehavior"],
                    "properties":{
                        "agentId":{"pattern":"^[A-Za-z0-9_-]{1,128}$"},
                        "prompt":{"maxLength":PAIRED_PROMPT_LIMIT},
                        "idempotencyKey":{"pattern":"^[A-Za-z0-9_-]{1,128}$"},
                        "activeTurnBehavior":{"const":"queue"}, "notifyOnFinish":{"const":false}
                    },
                    "not":{"required":["sessionMode"]}
                });
                output["properties"]["serverId"] = json!({"type":"string"});
                output["properties"]["agentId"] = json!({"type":"string"});
                output["if"] = json!({"required":["serverId"]});
                output["then"] = json!({
                    "required":["agentId","deliveryStatus","messageId","activeTurnBehavior","guidance"],
                    "properties":{"activeTurnBehavior":{"const":"queue"}},
                    "not":{"required":["status"]}
                });
                output["else"] = json!({"required":["status"]});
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
            "sessionMode"
                if send
                    && value.as_str().is_some_and(|mode| {
                        !mode.is_empty()
                            && mode.trim() == mode
                            && mode.len() <= MODE_ID_LIMIT
                            && !mode.chars().any(char::is_control)
                    }) => {}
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

pub(super) fn is_paired_send(name: &str, input: &Value) -> bool {
    name == "send_agent_prompt" && input.get("serverId").is_some()
}

pub(super) fn prepare_paired(args: Value) -> Result<(&'static str, Value), &'static str> {
    let fields = args.as_object().ok_or("arguments must be an object")?;
    for (key, value) in fields {
        match key.as_str() {
            "serverId" | "agentId"
                if value
                    .as_str()
                    .is_some_and(super::workspaces::valid_paired_id) => {}
            "prompt"
                if value.as_str().is_some_and(|prompt| {
                    !prompt.trim().is_empty()
                        && prompt.len() <= PAIRED_PROMPT_LIMIT
                        && !prompt.contains('\0')
                }) => {}
            "activeTurnBehavior" if value == "queue" => {}
            "notifyOnFinish" if value == false => {}
            _ => return Err("invalid paired prompt argument"),
        }
    }
    if ["serverId", "agentId", "prompt", "activeTurnBehavior"]
        .iter()
        .any(|key| !fields.contains_key(*key))
    {
        return Err("paired prompts require serverId, agentId, prompt and explicit queue behavior");
    }
    Ok((
        "mcp.host.queue",
        json!({
            "serverId":args["serverId"],"agentId":args["agentId"],"prompt":args["prompt"],"activeTurnBehavior":"queue"
        }),
    ))
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= ID_LIMIT && !id.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_accepts_only_trimmed_nonempty_mode_ids_within_the_byte_limit() {
        let action = |mode| {
            prepare(
                "send_agent_prompt",
                json!({"agentId":"target","prompt":"hello","sessionMode":mode}),
                None,
                None,
            )
        };
        let mode = "x".repeat(MODE_ID_LIMIT);
        assert_eq!(action(json!(mode)).unwrap().1["args"]["sessionMode"], mode);
        for value in [
            Value::Null,
            json!(42),
            json!(""),
            json!(" review"),
            json!("review "),
            json!("re\u{7f}view"),
            json!("\u{e9}".repeat(257)),
        ] {
            assert!(action(value).is_err());
        }
    }
}
