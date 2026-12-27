//! Bounded graphical projections of recognized provider notifications.
use serde_json::{Value, json};

const TEXT: usize = 16 * 1024;
const FIELD: usize = 2048;
const MAX_TASKS: usize = 256;

pub(super) fn item(data: &Value, provider: &str) -> Option<Value> {
    let kind = data["kind"].as_str()?;
    let payload = &data["payload"];
    match kind {
        "claude_workflow_card" if provider == "claude" => {
            let status = payload["status"].as_str()?;
            if !matches!(status, "running" | "completed" | "failed" | "canceled") {
                return None;
            }
            tool(
                provider,
                &payload["callId"],
                "Workflow",
                status,
                json!({"type":"plain_text","label":"Workflow"}),
            )
        }
        "codex_context_compaction" if provider == "codex" => {
            let status = payload["status"].as_str()?;
            matches!(status, "loading" | "completed")
                .then(|| json!({"type":"compaction","status":status}))
        }
        "codex_sub_agent" => {
            let mut row = tool(
                provider,
                &payload["callId"],
                "Sub-agent",
                payload["status"].as_str()?,
                json!({"type":"sub_agent","subAgentType":"Sub-agent","log":"","actions":[]}),
            )?;
            row["name"] = json!("Sub-agent");
            Some(row)
        }
        "provider_task_inventory" if payload["items"].is_array() => {
            Some(json!({"type":"todo","items":payload["items"]}))
        }
        "turn/plan/updated" if payload["method"] == kind => {
            todo(&payload["params"]["plan"], "step")
        }
        "session/update" if payload["method"] == kind => {
            let update = &payload["params"]["update"];
            match update["sessionUpdate"].as_str()? {
                "plan" => todo(&update["entries"], "content"),
                "tool_call" | "tool_call_update" => acp(update, provider),
                _ => None,
            }
        }
        "item/started" | "item/completed" if payload["method"] == kind => codex(
            &payload["params"]["item"],
            provider,
            kind == "item/completed",
            payload["pilsnerBundledMcp"] == true,
        ),
        _ => None,
    }
}

fn text(value: &Value, limit: usize) -> Option<&str> {
    let text = value.as_str()?;
    (!text.trim().is_empty() && !text.contains('\0')).then(|| {
        let end = text.floor_char_boundary(text.len().min(limit));
        &text[..end]
    })
}

fn task_state(value: &Value) -> Option<&'static str> {
    match value.as_str()? {
        "pending" => Some("pending"),
        "inProgress" | "in_progress" => Some("in_progress"),
        "completed" => Some("completed"),
        _ => None,
    }
}

fn todo(values: &Value, field: &str) -> Option<Value> {
    let entries = values.as_array()?;
    let items = entries
        .iter()
        .take(MAX_TASKS)
        .filter_map(|entry| {
            let text = text(&entry[field], FIELD)?;
            let status = task_state(&entry["status"])?;
            Some(json!({"text":text,"status":status,"completed":status=="completed"}))
        })
        .collect::<Vec<_>>();
    if !entries.is_empty() && items.is_empty() {
        return None;
    }
    Some(json!({"type":"todo","items":items}))
}

fn status(value: &Value, finished: bool) -> &str {
    value
        .as_str()
        .unwrap_or(if finished { "completed" } else { "running" })
}

fn codex(item: &Value, provider: &str, finished: bool, bundled_mcp: bool) -> Option<Value> {
    let state = status(&item["status"], finished);
    let (name, detail) = match item["type"].as_str()? {
        "commandExecution" => {
            let command = match &item["command"] {
                Value::Array(parts) if !parts.is_empty() && parts.len() <= 32 => parts
                    .iter()
                    .map(|part| text(part, 512))
                    .collect::<Option<Vec<_>>>()?
                    .join(" "),
                raw => text(raw, FIELD)?.to_owned(),
            };
            let mut detail = json!({"type":"shell","command":command});
            if let Some(cwd) = text(&item["cwd"], FIELD) {
                detail["cwd"] = json!(cwd);
            }
            if let Some(exit) = item["exitCode"].as_i64() {
                detail["exitCode"] = json!(exit);
            }
            ("Bash", detail)
        }
        "fileChange" => {
            let first = item["changes"].as_array()?.first()?;
            let path = text(&first["path"], FIELD)?;
            let action = first["kind"]
                .as_str()
                .or_else(|| first["kind"]["type"].as_str());
            if action == Some("add") {
                ("Write", json!({"type":"write","filePath":path}))
            } else {
                ("Edit", json!({"type":"edit","filePath":path}))
            }
        }
        "webSearch" => {
            let query =
                text(&item["query"], FIELD).or_else(|| text(&item["action"]["query"], FIELD))?;
            (
                "Search",
                json!({"type":"search","toolName":"web_search","query":query}),
            )
        }
        "mcpToolCall" if bundled_mcp => return bundled_tool(item, provider, state),
        "mcpToolCall" | "dynamicToolCall" => (
            item["tool"].as_str().unwrap_or("Tool"),
            json!({"type":"unknown","input":null,"output":null}),
        ),
        "plan" if finished => (
            "Plan",
            json!({"type":"plan","text":text(&item["text"],TEXT)?}),
        ),
        _ => return None,
    };
    tool(provider, &item["id"], name, state, detail)
}

fn bounded_tool_data(value: &Value) -> Option<&Value> {
    (!value.is_null() && serde_json::to_vec(value).ok()?.len() <= 32 * 1024).then_some(value)
}

fn bundled_tool(item: &Value, provider: &str, state: &str) -> Option<Value> {
    let name = text(&item["tool"], 128)?;
    let input = bounded_tool_data(&item["arguments"]);
    let result = &item["result"];
    let output = bounded_tool_data(&result["structuredContent"]);
    // The workspace application uses the original Paseo namespace for its
    // presentation catalog; only the host's own injected server gets this alias.
    let mut row = tool(
        provider,
        &item["id"],
        name,
        state,
        json!({"type":"unknown","input":input,"output":output}),
    )?;
    row["mcp"] = json!({"server":"paseo","tool":name});
    Some(row)
}

fn acp(item: &Value, provider: &str) -> Option<Value> {
    let raw = &item["rawInput"];
    let path = || {
        item["locations"]
            .as_array()
            .and_then(|locations| locations.first())
            .and_then(|location| text(&location["path"], FIELD))
            .or_else(|| text(&raw["filePath"], FIELD))
            .or_else(|| text(&raw["path"], FIELD))
    };
    let title = text(&item["title"], FIELD);
    let (name, detail) = match item["kind"].as_str() {
        Some("execute") => (
            "Bash",
            json!({"type":"shell","command":text(&raw["command"],FIELD).or(title)?}),
        ),
        Some("read") => ("Read", json!({"type":"read","filePath":path()?})),
        Some("edit") => ("Edit", json!({"type":"edit","filePath":path()?})),
        Some("write") => ("Write", json!({"type":"write","filePath":path()?})),
        Some("search") => (
            "Search",
            json!({"type":"search","query":text(&raw["query"],FIELD).or(title)?}),
        ),
        Some("fetch") => (
            "Fetch",
            json!({"type":"fetch","url":text(&raw["url"],FIELD)?}),
        ),
        _ => ("Tool", json!({"type":"plain_text"})),
    };
    tool(
        provider,
        &item["toolCallId"],
        name,
        item["status"].as_str().unwrap_or("running"),
        detail,
    )
}

fn tool(provider: &str, id: &Value, name: &str, state: &str, detail: Value) -> Option<Value> {
    let mut row = super::log_activity::tool(provider, id.as_str()?, name, state)?;
    if row["status"] == "failed" {
        row["error"] = json!("The tool failed");
    }
    row["detail"] = detail;
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_projects_only_proven_bundled_mcp_details() {
        let mut data = json!({"kind":"item/completed","payload":{
            "method":"item/completed","params":{"item":{
                "id":"fixture-call","type":"mcpToolCall","server":"pilsner","status":"completed",
                "tool":"create_workspace","arguments":{"isolation":"local","title":"QA workspace"},
                "result":{"structuredContent":{"workspaceId":"wks_qa"},"_meta":{"private":"discard"}}
            }}
        }});
        let external = item(&data, "codex").unwrap();
        assert!(external["mcp"].is_null());
        assert!(external["detail"]["input"].is_null());
        assert!(external["detail"]["output"].is_null());
        data["payload"]["pilsnerBundledMcp"] = json!(true);
        let bundled = item(&data, "codex").unwrap();
        assert_eq!(
            bundled["mcp"],
            json!({"server":"paseo","tool":"create_workspace"})
        );
        assert_eq!(bundled["detail"]["input"]["title"], "QA workspace");
        assert_eq!(bundled["detail"]["output"]["workspaceId"], "wks_qa");
        assert!(!bundled.to_string().contains("discard"));
        data["payload"]["params"]["item"]["result"]["structuredContent"] =
            json!("x".repeat(64 * 1024));
        assert!(item(&data, "codex").unwrap()["detail"]["output"].is_null());
    }
}
