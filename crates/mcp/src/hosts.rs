//! Tool contract for the local host and its registered destinations.
use serde_json::{Value, json};

pub(super) fn handles(name: &str) -> bool {
    name == "list_hosts"
}

pub(super) fn definitions() -> Vec<Value> {
    vec![json!({
        "name":"list_hosts",
        "title":"List hosts",
        "description":"Discover this host and registered destination hosts for fleet tools.",
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "outputSchema":{"type":"object","required":["self","hosts"],"additionalProperties":false,
            "properties":{
                "self":{"type":"object","required":["serverId","label"],"additionalProperties":false,
                    "properties":{"serverId":{"type":"string"},"label":{"type":"string"}}},
                "hosts":{"type":"array","items":{"type":"object","additionalProperties":false,
                    "required":["registrationId","serverId","label","status"],
                    "properties":{"registrationId":{"type":"string"},"serverId":{"type":"string"},
                        "label":{"type":["string","null"]},
                        "status":{"enum":["recently_reachable","recent_attempt_failed","disabled",null],
                            "description":"Disabled locally, or the last paired link observation within 60 seconds. A failed attempt does not establish that the host is offline. Null when unknown."}}}}
            }},
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false},
    })]
}

pub(super) fn prepare(args: Value) -> Result<(&'static str, Value), &'static str> {
    if !args.as_object().is_some_and(|args| args.is_empty()) {
        return Err("list_hosts does not accept arguments");
    }
    Ok(("host.directory", args))
}
