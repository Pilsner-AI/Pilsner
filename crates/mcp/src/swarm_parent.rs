//! The model supplies only the exact review and its decision. The subprocess
//! provides the launch identity and proof outside the tool arguments.
use serde_json::{Value, json};

const LIST: &str = "list_swarm_parent_reviews";
const DECIDE: &str = "decide_swarm_parent_review";

pub(super) fn handles(name: &str) -> bool {
    matches!(name, LIST | DECIDE)
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

pub(super) fn definitions() -> Vec<Value> {
    let id = json!({"type":"string","minLength":1,"maxLength":128});
    let revision = json!({"type":"integer","minimum":1});
    let review = object(
        json!({
            "approvalId":id,"attemptId":id,"runId":id,"childAgentId":id,
            "nodeKind":{"enum":["analysis","review"]},"riskClass":{"enum":["r0","r1"]},
            "provider":id,"reservedCents":{"type":"integer","minimum":0},
            "runRevision":revision,"policyRevision":revision,
            "expiresAt":{"type":"string","format":"date-time"}
        }),
        &[
            "approvalId",
            "attemptId",
            "runId",
            "childAgentId",
            "nodeKind",
            "riskClass",
            "provider",
            "reservedCents",
            "runRevision",
            "policyRevision",
            "expiresAt",
        ],
    );
    vec![
        json!({"name":LIST,"title":"List Swarm parent reviews",
            "description":"Find pending low-risk Swarm dispatch approvals for your direct children in this workspace. Requires a live launch and workspace admin opt-in.",
            "inputSchema":object(json!({}), &[]),
            "outputSchema":object(json!({"reviews":{"type":"array","items":review}}), &["reviews"]),
            "annotations":{"readOnlyHint":true,"openWorldHint":false}}),
        json!({"name":DECIDE,"title":"Decide Swarm parent review",
            "description":"Approve or reject one exact pending child dispatch returned by list_swarm_parent_reviews. Pass the entire unchanged review and a short reason.",
            "inputSchema":object(json!({"review":review,"approve":{"type":"boolean"},
                "reason":{"type":"string","minLength":1,"maxLength":512}}), &["review","approve","reason"]),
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
    let workspace = workspace.ok_or("launch workspace required")?;
    let agent = agent.ok_or("launch agent required")?;
    let fields = args.as_object().ok_or("arguments must be an object")?;
    let method = match name {
        LIST if fields.is_empty() => "mcp.swarm.parent-review.list",
        DECIDE
            if fields.len() == 3
                && args["review"].is_object()
                && args["approve"].is_boolean()
                && args["reason"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty() && s.len() <= 512) =>
        {
            "mcp.swarm.parent-review.decide"
        }
        _ => return Err("invalid parent review arguments"),
    };
    Ok((
        method,
        json!({"workspace":workspace,"agent":agent,"args":args}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_arguments_cannot_supply_or_override_launch_identity() {
        let (_, args) = prepare(LIST, json!({}), Some("workspace"), Some("parent")).unwrap();
        assert!(args.get("delegationToken").is_none());
        assert_eq!(args["agent"], "parent");
        assert!(
            prepare(
                LIST,
                json!({"agent":"other"}),
                Some("workspace"),
                Some("parent")
            )
            .is_err()
        );
        assert!(prepare(LIST, json!({}), Some("workspace"), None).is_err());
    }
}
