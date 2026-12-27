//! CLI summaries deliberately omit native tool inputs, outputs and errors.
use pilsner_storage::Event;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) fn item(event: &Event, provider: &str) -> Option<(Value, Vec<Value>)> {
    let data = &event.data;
    let request_id = || {
        data["requestId"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
    };
    let first = match event.kind.as_str() {
        "permission_requested" => {
            let kind = match data["kind"].as_str()? {
                kind @ ("command" | "file_change" | "tool" | "plan") => kind,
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
            let kind = data["kind"].as_str()?;
            let frame = &data["payload"];
            if kind == "user" && frame["type"] == kind && frame["message"]["role"] == "user" {
                let mut results = claude_results(frame, provider)?;
                let first = results.next()?;
                return Some((first, results.collect()));
            }
            let (id, name, status) = native_tool(kind, frame)?;
            tool(provider, id, name, status)?
        }
        _ => return None,
    };
    Some((first, Vec::new()))
}

fn claude_results<'a>(
    frame: &'a Value,
    provider: &'a str,
) -> Option<impl Iterator<Item = Value> + 'a> {
    Some(
        frame
            .pointer("/message/content")?
            .as_array()?
            .iter()
            .filter_map(move |result| {
                if result["type"] != "tool_result" {
                    return None;
                }
                let status = if result["is_error"] == true {
                    "failed"
                } else {
                    "completed"
                };
                tool(provider, result["tool_use_id"].as_str()?, "Tool", status)
            }),
    )
}

/// Ordinary timelines expose only normalized, allowlisted tool events.
pub(super) fn bundled_tool(data: &Value, provider: &str, show_detail: bool) -> Option<Value> {
    let payload = &data["payload"];
    let id = payload["callId"].as_str()?;
    let status = payload["status"].as_str()?;
    match data["kind"].as_str()? {
        "mock_file"
            if provider == "mock" && id.starts_with("mock-file:") && status == "completed" =>
        {
            let mut row = tool(provider, id, "read", status)?;
            if show_detail {
                let content = payload["content"].as_str()?;
                row["detail"] =
                    json!({"type":"read","filePath":"src/large-file.txt","content":content});
            }
            Some(row)
        }
        "mock_diff"
            if provider == "mock" && id.starts_with("mock-diff:") && status == "completed" =>
        {
            let mut row = tool(provider, id, "edit", status)?;
            if show_detail {
                let diff = payload["unifiedDiff"].as_str()?;
                row["detail"] =
                    json!({"type":"edit","filePath":"src/large-diff.ts","unifiedDiff":diff});
            }
            Some(row)
        }
        "mock_tool_call"
            if provider == "mock" && id.starts_with("mock-command:") && status == "completed" =>
        {
            let mut row = tool(provider, id, "Bash", status)?;
            let index = payload["index"].as_u64().filter(|index| *index < 120);
            let label =
                index.map_or_else(|| "fixture command".into(), |i| format!("echo stress-{i}"));
            row["detail"] = json!({"type":"shell","command":label});
            Some(row)
        }
        "mock_submission_tool" if provider == "mock" && id.starts_with("mock-submission:") => {
            let (name, detail) = match payload["shape"].as_str()? {
                "read" | "read-and-burst" => {
                    ("Read", json!({"type":"read","filePath":"fixture.txt"}))
                }
                "edit-and-burst" => (
                    "Edit",
                    json!({"type":"edit","filePath":"fixture.txt","oldString":"before","newString":"after"}),
                ),
                "burst" => (
                    "Bash",
                    json!({"type":"shell","command":"node scripts/simulate-stream-burst.mjs","output":"[burst] tick 1 userIsAtBottom=true"}),
                ),
                "claude-shell" => ("Bash", json!({"type":"shell","command":"fixture command"})),
                "codex-shell" => (
                    "Command",
                    json!({"type":"shell","command":"fixture command"}),
                ),
                _ => return None,
            };
            let mut row = tool(provider, id, name, status)?;
            row["detail"] = detail;
            Some(row)
        }
        "mock_overview_tool" if provider == "mock" && id.starts_with("mock-overview:") => {
            let (name, detail) = match payload["shape"].as_str()? {
                "read" => {
                    let mut detail = json!({"type":"read","filePath":"src/conversation-list.tsx"});
                    if status == "completed" {
                        detail["content"] = json!(
                            "export function ConversationList() {\n  return renderConversation();\n}"
                        );
                    }
                    ("read", detail)
                }
                "search" => (
                    "grep",
                    json!({"type":"search","query":"scrollToEnd","toolName":"grep"}),
                ),
                "edit" => (
                    "edit",
                    json!({"type":"edit","filePath":"src/scroll-anchor.ts","oldString":"80","newString":"160"}),
                ),
                "shell" => (
                    "bash",
                    json!({"type":"shell","command":"printf 'fixture complete'"}),
                ),
                _ => return None,
            };
            let mut row = tool(provider, id, name, status)?;
            if show_detail {
                row["detail"] = detail;
            }
            Some(row)
        }
        "hoplite_workspace_phase" if id.starts_with("hoplite-run-phase:") => {
            let mut row = tool(provider, id, "Workspace", status)?;
            row["name"] = json!("Hoplite workspace");
            if show_detail {
                let label = payload["label"].as_str()?;
                if label.len() <= 512 && !label.chars().any(char::is_control) {
                    row["detail"]["label"] = json!(label);
                }
                row["detail"]["icon"] = json!("wrench");
            }
            Some(row)
        }
        "muse_tool_call" => {
            let mut row = tool(provider, id, payload["name"].as_str()?, status)?;
            if show_detail && row["status"] == "failed" {
                // The graphical codec requires a non-null error for failed calls.
                row["error"] = json!("The tool failed");
            }
            Some(row)
        }
        _ => None,
    }
}

pub(super) fn tool(provider: &str, id: &str, name: &str, state: &str) -> Option<Value> {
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
    let call_id = base16ct::lower::encode_string(&digest.finalize());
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

fn native_tool<'a>(kind: &str, frame: &'a Value) -> Option<(&'a str, &'a str, &'a str)> {
    // The saved provider is a configurable profile name. Distinguish native
    // protocols by their RPC method or tagged event, independently of aliases.
    let (id, name, status) = match kind {
        event @ ("item/started" | "item/completed") if frame["method"] == event => {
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
        "session/update" if frame["method"] == kind => {
            let item = frame.pointer("/params/update")?;
            let status = match item["sessionUpdate"].as_str()? {
                "tool_call" => item["status"].as_str().unwrap_or("pending"),
                // An update carrying title, content, or output need not change status.
                "tool_call_update" => {
                    let status = item["status"].as_str()?;
                    // The provider adapter fills a status into detail-only updates;
                    // the initial tool_call already published the running row.
                    if matches!(status, "pending" | "inProgress" | "in_progress" | "running") {
                        return None;
                    }
                    status
                }
                _ => return None,
            };
            let name = if item["pilsnerPartialUpdate"] == true {
                "Tool"
            } else {
                match item["kind"].as_str() {
                    Some("execute") => "Bash",
                    Some("read") => "Read",
                    Some("edit") => "Edit",
                    Some("delete") => "Delete",
                    Some("move") => "Move",
                    Some("search") => "Search",
                    Some("fetch") => "Fetch",
                    _ => "Tool",
                }
            };
            (item["toolCallId"].as_str()?, name, status)
        }
        event @ ("tool_execution_start" | "tool_execution_end") if frame["type"] == event => {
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
        "tool_use" if frame["type"] == kind => {
            let item = &frame["part"];
            if item["type"] != "tool" {
                return None;
            }
            (
                item["callID"].as_str()?,
                item["tool"].as_str()?,
                item["state"]["status"].as_str()?,
            )
        }
        "stream_event"
            if frame["type"] == kind && frame["event"]["type"] == "content_block_start" =>
        {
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
