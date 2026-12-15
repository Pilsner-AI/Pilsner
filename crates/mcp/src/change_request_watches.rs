//! Agent-scoped watches for the launch workspace's configured forge.
use serde_json::{Value, json};

const SUBSCRIBE: &str = "subscribe_change_request";
const UNSUBSCRIBE: &str = "unsubscribe_change_request";

pub(super) fn handles(name: &str) -> bool {
    matches!(name, SUBSCRIBE | UNSUBSCRIBE)
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

pub(super) fn definitions() -> Vec<Value> {
    let url = json!({"type":"string","minLength":1,"maxLength":2048,
        "description":"HTTPS pull or merge request URL in the launch workspace's registered repository."});
    let state = json!({"enum":["pending","failed","passed","neutral"]});
    let check = schema(
        json!({"id":{"type":"string"},"name":{"type":"string"},"url":{"type":"string"},"state":state}),
        &["id", "name", "state"],
    );
    let status = schema(
        json!({"url":{"type":"string"},"state":{"enum":["open","closed","merged"]},
        "headSha":{"type":"string"},"checksState":state,"checks":{"type":"array","items":check},
        "reviewDecision":{"type":["string","null"]},"subscribed":{"type":"boolean"},"stale":{"type":"boolean"}}),
        &[
            "url",
            "state",
            "headSha",
            "checksState",
            "checks",
            "reviewDecision",
            "subscribed",
            "stale",
        ],
    );
    vec![
        json!({"name":SUBSCRIBE,"title":"Watch change request",
            "description":"Return the current pull or merge request status and receive updates after the current turn.",
            "inputSchema":schema(json!({"url":url}),&["url"]),"outputSchema":status,
            "annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":true,"openWorldHint":true}}),
        json!({"name":UNSUBSCRIBE,"title":"Stop watching change request",
            "description":"Stop your watch and discard its unsent updates.",
            "inputSchema":schema(json!({"url":url}),&["url"]),
            "outputSchema":schema(json!({"url":{"type":"string"},"removed":{"type":"boolean"}}),&["url","removed"]),
            "annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}),
    ]
}

pub(super) fn prepare(
    name: &str,
    args: Value,
    workspace: Option<&str>,
    agent: Option<&str>,
) -> Result<(&'static str, Value), &'static str> {
    let fields = args.as_object().ok_or("arguments must be an object")?;
    if fields.keys().any(|key| key != "url") {
        return Err("unknown watch argument");
    }
    let url = args["url"]
        .as_str()
        .map(str::trim)
        .filter(|url| !url.is_empty() && url.len() <= 2048 && !url.chars().any(char::is_control))
        .ok_or("a change request URL is required")?;
    let (workspace, agent) = workspace
        .zip(agent)
        .filter(|(w, a)| {
            [w, a].into_iter().all(|id| {
                !id.is_empty()
                    && id.trim() == *id
                    && id.len() <= 256
                    && !id.chars().any(char::is_control)
            })
        })
        .ok_or("change request watches require an agent-scoped workspace session")?;
    let method = match name {
        SUBSCRIBE => "mcp.change_request.subscribe",
        UNSUBSCRIBE => "mcp.change_request.unsubscribe",
        _ => return Err("unknown watch tool"),
    };
    Ok((
        method,
        json!({"workspace":workspace,"agent":agent,"args":{"url":url}}),
    ))
}
