//! Track children only from thread-scoped Codex spawn items.
use crate::{
    ProviderChildObservation, ProviderChildStatus, ProviderChildTool, ProviderChildUpdate,
    ProviderEvent,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const MAX_CHILDREN: usize = 64;
const MAX_RECEIVERS: usize = 16;
const MAX_ID: usize = 256;
const MAX_TEXT: usize = 32 * 1024;
const MAX_STREAMED_ITEMS: usize = 128;

#[derive(Default)]
pub(crate) struct Children {
    known: HashMap<String, Child>,
}

struct Child {
    parent: String,
    call: String,
    turn: Option<String>,
    status: ProviderChildStatus,
    streamed: HashSet<String>,
}

impl Children {
    /// Return whether the notification must not enter the parent event stream.
    pub(crate) fn route(
        &mut self,
        root: &str,
        root_turn: Option<&str>,
        method: &str,
        params: &Value,
        events: &mut Vec<ProviderEvent>,
    ) -> bool {
        let Some(thread) = field(params, "threadId") else {
            // Missing provenance is not evidence that a notification belongs to the parent.
            return true;
        };
        if thread != root && !self.known.contains_key(thread) {
            return true;
        }
        let item = match method {
            "item/started" | "item/completed" => params.get("item"),
            "codex/event/item_completed" => params["msg"].get("item"),
            _ => None,
        };
        if let Some(item) = item {
            let item_type = item["type"].as_str().unwrap_or_default();
            if matches!(
                item_type,
                "collabAgentToolCall"
                    | "collab_agent_tool_call"
                    | "subAgentActivity"
                    | "sub_agent_activity"
            ) {
                let turn = if thread == root {
                    root_turn
                } else {
                    self.known
                        .get(thread)
                        .and_then(|child| child.turn.as_deref())
                };
                if !same_turn(params, turn)
                    || (method == "codex/event/item_completed"
                        && params["msg"]["type"] != "item_completed")
                    || item
                        .get("senderThreadId")
                        .is_some_and(|sender| sender.as_str() != Some(thread))
                {
                    return true;
                }
                match (item_type, item["tool"].as_str(), item["kind"].as_str()) {
                    ("subAgentActivity" | "sub_agent_activity", _, Some("started")) => {
                        if let (Some(call), Some(child)) =
                            (field(item, "id"), field(item, "agentThreadId"))
                        {
                            self.admit(root, thread, call, child, events);
                        }
                    }
                    ("subAgentActivity" | "sub_agent_activity", _, Some("interrupted")) => {
                        if let Some(child) = field(item, "agentThreadId") {
                            self.report_status(
                                thread,
                                child,
                                ProviderChildStatus::Cancelled,
                                events,
                            );
                        }
                    }
                    ("collabAgentToolCall" | "collab_agent_tool_call", Some("spawnAgent"), _) => {
                        if let (Some(call), Some(receivers)) =
                            (field(item, "id"), item["receiverThreadIds"].as_array())
                            && receivers.len() <= MAX_RECEIVERS
                            && receivers
                                .iter()
                                .all(|value| value.as_str().is_some_and(valid_id))
                        {
                            for child in receivers.iter().filter_map(Value::as_str) {
                                self.admit(root, thread, call, child, events);
                            }
                        }
                    }
                    (
                        "collabAgentToolCall" | "collab_agent_tool_call",
                        Some("wait" | "closeAgent"),
                        _,
                    ) if method == "item/completed" => {
                        if let Some(states) = item["agentsStates"].as_object()
                            && states.len() <= MAX_RECEIVERS
                        {
                            for (child, state) in states {
                                if let Some(status) = status(&state["status"]) {
                                    self.report_status(thread, child, status, events);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                return true;
            }
        }
        if thread == root {
            return false;
        }
        let child = self.known.get_mut(thread).expect("known child");
        if method == "turn/started" {
            if let Some(turn) = field(&params["turn"], "id")
                && child.turn.as_deref() != Some(turn)
            {
                child.turn = Some(turn.into());
                child.streamed.clear();
                child.status = ProviderChildStatus::Running;
                child.emit(
                    thread,
                    ProviderChildUpdate::TurnStarted {
                        turn_id: turn.into(),
                    },
                    events,
                );
            }
            return true;
        }
        if !same_turn(params, child.turn.as_deref()) {
            return true;
        }
        match method {
            "turn/completed" => {
                if field(&params["turn"], "id").is_some()
                    && let Some(status) = status(&params["turn"]["status"])
                    && status != ProviderChildStatus::Running
                {
                    child.set_status(thread, status, events);
                }
            }
            "item/agentMessage/delta" => {
                if let (Some(item), Some(text)) =
                    (field(params, "itemId"), bounded_text(params.get("delta")))
                    && (child.streamed.contains(item) || child.streamed.len() < MAX_STREAMED_ITEMS)
                {
                    child.streamed.insert(item.into());
                    child.emit(
                        thread,
                        ProviderChildUpdate::TextDelta { text: text.into() },
                        events,
                    );
                }
            }
            "item/started" | "item/completed" => {
                let item = &params["item"];
                let completed = method == "item/completed";
                if let Some(item_id) = field(item, "id") {
                    match item["type"].as_str() {
                        Some("agentMessage") if completed => {
                            if !child.streamed.contains(item_id)
                                && let Some(text) = bounded_text(item.get("text"))
                            {
                                child.emit(
                                    thread,
                                    ProviderChildUpdate::TextDelta { text: text.into() },
                                    events,
                                );
                            }
                        }
                        kind => {
                            if let Some(kind) = tool(kind) {
                                child.emit(
                                    thread,
                                    ProviderChildUpdate::Tool {
                                        item_id: item_id.into(),
                                        kind,
                                        completed,
                                    },
                                    events,
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        true
    }

    fn admit(
        &mut self,
        root: &str,
        parent: &str,
        call: &str,
        thread: &str,
        events: &mut Vec<ProviderEvent>,
    ) {
        if thread == root
            || thread == parent
            || self.known.len() >= MAX_CHILDREN
            || self.known.contains_key(thread)
        {
            return;
        }
        let child = Child {
            parent: parent.into(),
            call: call.into(),
            turn: None,
            status: ProviderChildStatus::Running,
            streamed: HashSet::new(),
        };
        child.emit(thread, ProviderChildUpdate::Started, events);
        self.known.insert(thread.into(), child);
    }

    fn report_status(
        &mut self,
        parent: &str,
        thread: &str,
        status: ProviderChildStatus,
        events: &mut Vec<ProviderEvent>,
    ) {
        if let Some(child) = self.known.get_mut(thread)
            && child.parent == parent
            && child.status == ProviderChildStatus::Running
        {
            child.set_status(thread, status, events);
        }
    }
}

impl Child {
    fn emit(&self, thread: &str, update: ProviderChildUpdate, events: &mut Vec<ProviderEvent>) {
        events.push(ProviderEvent::ChildObserved {
            observation: ProviderChildObservation {
                thread_id: thread.into(),
                parent_thread_id: self.parent.clone(),
                call_id: self.call.clone(),
                update,
            },
        });
    }

    fn set_status(
        &mut self,
        thread: &str,
        status: ProviderChildStatus,
        events: &mut Vec<ProviderEvent>,
    ) {
        if self.status != status {
            self.status = status;
            self.emit(thread, ProviderChildUpdate::Status { status }, events);
        }
    }
}

fn same_turn(params: &Value, current: Option<&str>) -> bool {
    let provided = params.get("turnId").or_else(|| params.pointer("/turn/id"));
    provided.is_none_or(|value| {
        value
            .as_str()
            .filter(|s| valid_id(s))
            .is_some_and(|turn| current.is_none_or(|current| current == turn))
    })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().filter(|id| valid_id(id))
}

fn bounded_text(value: Option<&Value>) -> Option<&str> {
    value?
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= MAX_TEXT && !text.contains('\0'))
}

fn status(value: &Value) -> Option<ProviderChildStatus> {
    Some(match value.as_str()? {
        "running" | "pendingInit" | "inProgress" => ProviderChildStatus::Running,
        "completed" => ProviderChildStatus::Completed,
        "failed" | "errored" => ProviderChildStatus::Failed,
        "interrupted" | "cancelled" | "canceled" | "shutdown" => ProviderChildStatus::Cancelled,
        _ => return None,
    })
}

fn tool(value: Option<&str>) -> Option<ProviderChildTool> {
    Some(match value? {
        "commandExecution" => ProviderChildTool::CommandExecution,
        "fileChange" => ProviderChildTool::FileChange,
        "mcpToolCall" => ProviderChildTool::McpToolCall,
        "dynamicToolCall" => ProviderChildTool::DynamicToolCall,
        "webSearch" => ProviderChildTool::WebSearch,
        _ => return None,
    })
}
