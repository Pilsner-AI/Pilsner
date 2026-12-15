//! MCP declarations for process-bound permission decisions.
use serde_json::{Value, json};

const LIST: &str = "list_pending_permissions";
const RESPOND: &str = "respond_to_permission";

pub(super) fn handles(name: &str) -> bool {
    matches!(name, LIST | RESPOND)
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

pub(super) fn definitions() -> Vec<Value> {
    let action = object(
        json!({"id":{"enum":["allow_once","deny","cancel"]},"label":{"type":"string"},
          "behavior":{"enum":["allow","deny"]},"variant":{"enum":["primary"]}}),
        &["id", "label", "behavior"],
    );
    let request = object(
        json!({"id":{"type":"string","format":"uuid"},"provider":{"type":"string"},
          "kind":{"const":"tool"},"name":{"enum":["command","file_change","tool"]},
          "title":{"type":"string"},"actions":{"type":"array","items":action}}),
        &["id", "provider", "kind", "name", "title", "actions"],
    );
    let entry = object(
        json!({"agentId":{"type":"string"},"status":{"enum":["initializing","idle","running","error","closed"]},
          "request":request}),
        &["agentId", "status", "request"],
    );
    let allow = object(
        json!({"behavior":{"const":"allow"},"selectedActionId":{"const":"allow_once"}}),
        &["behavior"],
    );
    let deny = object(
        json!({"behavior":{"const":"deny"},"selectedActionId":{"enum":["deny","cancel"]},
          "interrupt":{"type":"boolean"},"message":{"type":"string","maxLength":8192}}),
        &["behavior"],
    );
    vec![
        json!({"name":LIST,"title":"List pending permissions",
          "description":"Return live permission requests visible to this session. Agent callers see only their descendants in the launch workspace. Private provider text stays in the native UI.",
          "inputSchema":object(json!({}), &[]),
          "outputSchema":object(json!({"permissions":{"type":"array","items":entry}}), &["permissions"]),
          "annotations":{"readOnlyHint":true,"openWorldHint":false}}),
        json!({"name":RESPOND,"title":"Respond to permission",
          "description":"Allow once, deny or cancel a live permission request. Agent callers may only respond for descendants in the launch workspace. A decision cannot be replayed or change provider inputs.",
          "inputSchema":object(json!({
             "agentId":{"type":"string","minLength":1,"maxLength":256,"description":"Full agent ID or a unique ID prefix within the launch workspace."},
             "requestId":{"type":"string","format":"uuid"},"response":{"type":"object","oneOf":[allow,deny]}
          }), &["agentId","requestId","response"]),
          "outputSchema":object(json!({"success":{"type":"boolean"}}), &["success"]),
          "annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":true}}),
    ]
}

pub(super) fn prepare(
    name: &str,
    args: Value,
    workspace: Option<&str>,
    agent: Option<&str>,
) -> Result<(&'static str, Value), &'static str> {
    let fields = args.as_object().ok_or("arguments must be an object")?;
    let rpc = match name {
        LIST if fields.is_empty() => "mcp.permission.list",
        RESPOND
            if fields.len() == 3
                && args["agentId"].as_str().is_some_and(valid_id)
                && args["requestId"]
                    .as_str()
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                && args["response"].is_object() =>
        {
            "mcp.permission.respond"
        }
        LIST | RESPOND => return Err("invalid permission tool arguments"),
        _ => return Err("unknown tool"),
    };
    let mut request = json!({"args":args});
    for (key, id) in [("workspace", workspace), ("agent", agent)] {
        if let Some(id) = id {
            if !valid_id(id) {
                return Err("invalid permission tool launch context");
            }
            request[key] = json!(id);
        }
    }
    Ok((rpc, request))
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}
