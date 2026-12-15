//! CLI summaries deliberately omit native tool inputs, outputs and errors.
use pilsner_storage::Event;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) fn item(event: &Event, provider: &str) -> Option<Value> {
    let data = &event.data;
    let request_id = || {
        data["requestId"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
    };
    Some(match event.kind.as_str() {
        "permission_requested" => {
            let kind = match data["kind"].as_str()? {
                kind @ ("command" | "file_change" | "tool") => kind,
                _ => return None,
            };
            json!({"type":"permission_requested","requestId":request_id()?,"kind":kind})
        }
        "permission_resolved" => {
            let choice = match data["choice"].as_str()? {
                choice @ ("allow_once" | "deny" | "cancel") => choice,
                _ => return None,
            };
            let reason = match data["reason"].as_str()? {
                reason @ ("explicit" | "timeout" | "no_listener" | "cancelled"
                | "provider_ended") => reason,
                _ => return None,
            };
            json!({"type":"permission_resolved","requestId":request_id()?,"choice":choice,"reason":reason})
        }
        "native" => {
            let (id, name, status) =
                native_tool(provider, data["kind"].as_str()?, &data["payload"])?;
            tool(provider, id, name, status)?
        }
        _ => return None,
    })
}

fn tool(provider: &str, id: &str, name: &str, state: &str) -> Option<Value> {
    let status = match state {
        "running" | "inProgress" | "in_progress" | "pending" => "running",
        "completed" => "completed",
        "failed" | "error" | "declined" => "failed",
        "canceled" | "cancelled" => "canceled",
        _ => return None,
    };
    if id.is_empty() || id.len() > 512 {
        return None;
    }
    // Vendor IDs are opaque and may be derived from input. Expose a stable
    // identifier without copying their contents into the projection.
    let mut digest = Sha256::new();
    digest.update(provider);
    digest.update([0]);
    digest.update(id);
    let call_id = format!("{:x}", digest.finalize());
    let name = if !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
    {
        name
    } else {
        "Tool"
    };
    Some(
        json!({"type":"tool_call","callId":call_id,"name":name,"status":status,
        "detail":{"type":"plain_text"},"error":null}),
    )
}

fn native_tool<'a>(
    provider: &str,
    kind: &str,
    frame: &'a Value,
) -> Option<(&'a str, &'a str, &'a str)> {
    let (id, name, status) = match (provider, kind) {
        ("codex", event @ ("item/started" | "item/completed")) => {
            let item = frame.pointer("/params/item")?;
            let name = match item["type"].as_str()? {
                "commandExecution" => "Bash",
                "fileChange" => "Edit",
                "mcpToolCall" => item["tool"].as_str().unwrap_or("MCP"),
                "dynamicToolCall" => item["tool"].as_str().unwrap_or("Tool"),
                "webSearch" => "Search",
                _ => return None,
            };
            let fallback = if event == "item/started" {
                "running"
            } else {
                "completed"
            };
            (
                item["id"].as_str()?,
                name,
                item["status"].as_str().unwrap_or(fallback),
            )
        }
        ("acp", "session/update") => {
            let item = frame.pointer("/params/update")?;
            if !matches!(
                item["sessionUpdate"].as_str(),
                Some("tool_call" | "tool_call_update")
            ) {
                return None;
            }
            let name = match item["kind"].as_str() {
                Some("execute") => "Bash",
                Some("read") => "Read",
                Some("edit") => "Edit",
                Some("delete") => "Delete",
                Some("move") => "Move",
                Some("search") => "Search",
                Some("fetch") => "Fetch",
                _ => "Tool",
            };
            (
                item["toolCallId"].as_str()?,
                name,
                item["status"].as_str().unwrap_or("running"),
            )
        }
        ("pi" | "omp", event @ ("tool_execution_start" | "tool_execution_end")) => {
            let status = if event == "tool_execution_start" {
                "running"
            } else if frame["isError"] == true {
                "failed"
            } else {
                "completed"
            };
            (
                frame["toolCallId"].as_str()?,
                frame["toolName"].as_str()?,
                status,
            )
        }
        ("opencode", "tool_use") => {
            let item = &frame["part"];
            (
                item["callID"].as_str()?,
                item["tool"].as_str()?,
                item["state"]["status"].as_str()?,
            )
        }
        ("claude", "stream_event") if frame["event"]["type"] == "content_block_start" => {
            let item = &frame["event"]["content_block"];
            if item["type"] != "tool_use" {
                return None;
            }
            (item["id"].as_str()?, item["name"].as_str()?, "running")
        }
        _ => return None,
    };
    Some((id, name, status))
}
