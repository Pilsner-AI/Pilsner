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
const MAX_ASSISTANT_ITEMS: usize = 128;
const MAX_TURN_IDS: usize = 128;
const MAX_PREFIX_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub(crate) struct Children {
    known: HashMap<String, Child>,
}

struct Child {
    parent: String,
    call: String,
    turn: Option<String>,
    status: ProviderChildStatus,
    seen_turns: HashSet<String>,
    assistant: Option<AssistantItems>,
    allow_unkeyed_assistant: bool,
}

#[derive(Default)]
struct AssistantItems {
    items: HashMap<String, Message>,
    retained_bytes: usize,
}

enum Message {
    Streaming(String),
    Unverifiable,
    Completed,
}

impl Children {
    pub(crate) fn owns_call(&self, parent: &str, call: &str) -> bool {
        self.known
            .values()
            .any(|child| child.parent == parent && child.call == call)
    }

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
                && !child.seen_turns.contains(turn)
            {
                if child.seen_turns.len() == MAX_TURN_IDS {
                    // Never evict a turn ID and let a delayed start reopen it.
                    child.assistant = None;
                    return true;
                }
                // Once two turns could own an unkeyed notification, require its turn ID.
                child.allow_unkeyed_assistant &= child.seen_turns.is_empty()
                    && child
                        .assistant
                        .as_ref()
                        .is_some_and(|assistant| assistant.items.is_empty());
                child.seen_turns.insert(turn.into());
                child.turn = Some(turn.into());
                child.assistant = Some(AssistantItems::default());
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
                if let Some(completed) = field(&params["turn"], "id")
                    && let Some(status) = status(&params["turn"]["status"])
                    && status != ProviderChildStatus::Running
                {
                    if child.turn.as_deref().is_some_and(|turn| turn != completed) {
                        return true;
                    }
                    if child.turn.is_none() {
                        child.seen_turns.insert(completed.into());
                        child.turn = Some(completed.into());
                    }
                    child.assistant = None;
                    child.set_status(thread, status, events);
                }
            }
            "item/agentMessage/delta" => {
                if let Some(item) = field(params, "itemId")
                    && let Some(assistant) = child.assistant_for(params)
                    && let Some(text) = assistant.delta(item, params.get("delta"))
                {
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
                            if (params.get("itemId").is_none()
                                || field(params, "itemId") == Some(item_id))
                                && let Some(assistant) = child.assistant_for(params)
                                && let Some(text) = assistant.complete(item_id, item.get("text"))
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
            seen_turns: HashSet::new(),
            assistant: Some(AssistantItems::default()),
            allow_unkeyed_assistant: true,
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
    fn assistant_for(&mut self, params: &Value) -> Option<&mut AssistantItems> {
        let matches = if params.get("turnId").is_some() {
            field(params, "turnId").is_some_and(|turn| self.turn.as_deref() == Some(turn))
        } else {
            self.allow_unkeyed_assistant
        };
        if matches
            && params.pointer("/turn/id").is_none_or(|turn| {
                self.turn
                    .as_deref()
                    .is_some_and(|id| turn.as_str() == Some(id))
            })
        {
            self.assistant.as_mut()
        } else {
            None
        }
    }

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

impl AssistantItems {
    fn entry(&mut self, item: &str) -> Option<&mut Message> {
        if !self.items.contains_key(item) && self.items.len() == MAX_ASSISTANT_ITEMS {
            return None;
        }
        Some(
            self.items
                .entry(item.into())
                .or_insert_with(|| Message::Streaming(String::new())),
        )
    }

    fn delta<'a>(&mut self, item: &str, value: Option<&'a Value>) -> Option<&'a str> {
        if value.and_then(Value::as_str) == Some("") {
            return None;
        }
        let text = bounded_text(value);
        let retained_bytes = self.retained_bytes;
        match self.entry(item)? {
            Message::Completed => return None,
            Message::Unverifiable => {}
            state => {
                let Message::Streaming(prefix) = state else {
                    unreachable!();
                };
                if let Some(text) = text
                    && prefix.len() + text.len() <= MAX_TEXT
                    && retained_bytes + text.len() <= MAX_PREFIX_BYTES
                {
                    prefix.push_str(text);
                    self.retained_bytes += text.len();
                } else {
                    let discarded = prefix.len();
                    *state = Message::Unverifiable;
                    self.retained_bytes -= discarded;
                }
            }
        }
        // Keep delivering valid deltas even if their prefix can no longer be verified.
        text
    }

    fn complete<'a>(&mut self, item: &str, value: Option<&'a Value>) -> Option<&'a str> {
        let Message::Streaming(prefix) = std::mem::replace(self.entry(item)?, Message::Completed)
        else {
            return None;
        };
        self.retained_bytes -= prefix.len();
        bounded_text(value)?
            .strip_prefix(prefix.as_str())
            .filter(|suffix| !suffix.is_empty())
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(children: &mut Children, method: &str, params: Value) -> Vec<(String, String)> {
        let mut events = Vec::new();
        assert!(children.route("root", Some("root-turn"), method, &params, &mut events));
        events
            .into_iter()
            .filter_map(|event| match event {
                ProviderEvent::ChildObserved { observation } => match observation.update {
                    ProviderChildUpdate::TextDelta { text } => Some((observation.thread_id, text)),
                    _ => None,
                },
                event => panic!("child routed into the parent stream: {event:?}"),
            })
            .collect()
    }

    fn family() -> Children {
        let mut children = Children::default();
        assert!(
            text(
                &mut children,
                "item/completed",
                json!({
                    "threadId": "root", "turnId": "root-turn",
                    "item": {"id": "spawn", "type": "collabAgentToolCall", "tool": "spawnAgent",
                        "receiverThreadIds": ["child", "sibling"]},
                })
            )
            .is_empty()
        );
        children
    }

    fn start(children: &mut Children, thread: &str, turn: &str) {
        assert!(
            text(
                children,
                "turn/started",
                json!({
                    "threadId": thread, "turn": {"id": turn},
                })
            )
            .is_empty()
        );
    }

    fn delta(
        children: &mut Children,
        thread: &str,
        turn: &str,
        item: &str,
        content: &str,
    ) -> Vec<(String, String)> {
        text(
            children,
            "item/agentMessage/delta",
            json!({
                "threadId": thread, "turnId": turn, "itemId": item, "delta": content,
            }),
        )
    }

    fn final_text(
        children: &mut Children,
        thread: &str,
        turn: &str,
        item: &str,
        content: &str,
    ) -> Vec<(String, String)> {
        text(
            children,
            "item/completed",
            json!({
                "threadId": thread, "turnId": turn,
                "item": {"type": "agentMessage", "id": item, "text": content},
            }),
        )
    }

    fn output(thread: &str, value: &str) -> Vec<(String, String)> {
        vec![(thread.into(), value.into())]
    }

    #[test]
    fn child_completion_supplies_only_the_verified_utf8_suffix() {
        let mut children = family();
        start(&mut children, "child", "one");
        let first = "caf\u{e9}";
        let accent = "\u{301}";
        let suffix = " \u{1f331} trailing text";
        let complete = format!("{first}{accent}{suffix}");
        assert_eq!(
            delta(&mut children, "child", "one", "a", first),
            output("child", first)
        );
        assert_eq!(
            delta(&mut children, "child", "one", "a", accent),
            output("child", accent)
        );
        assert_eq!(
            final_text(&mut children, "child", "one", "a", &complete),
            output("child", suffix)
        );
        assert!(final_text(&mut children, "child", "one", "a", &complete).is_empty());
        assert!(delta(&mut children, "child", "one", "a", "late").is_empty());
        assert_eq!(
            delta(&mut children, "child", "one", "b", "same"),
            output("child", "same")
        );
        assert!(final_text(&mut children, "child", "one", "b", "same").is_empty());
        assert!(final_text(&mut children, "child", "one", "b", "same with late suffix").is_empty());
        assert_eq!(
            final_text(&mut children, "child", "one", "c", "final only"),
            output("child", "final only")
        );
        assert!(final_text(&mut children, "child", "one", "c", "final only").is_empty());
    }

    #[test]
    fn conflicting_finals_and_mismatched_provenance_cannot_extend_a_child_item() {
        let mut children = family();
        start(&mut children, "child", "one");
        start(&mut children, "sibling", "one");
        assert_eq!(
            delta(&mut children, "child", "one", "a", "open"),
            output("child", "open")
        );
        assert_eq!(
            delta(&mut children, "sibling", "one", "a", "sibling"),
            output("sibling", "sibling")
        );
        assert!(final_text(&mut children, "stranger", "one", "a", "open private").is_empty());
        assert!(final_text(&mut children, "child", "wrong-turn", "a", "open private").is_empty());
        assert!(final_text(&mut children, "sibling", "one", "a", "open private").is_empty());
        assert!(final_text(&mut children, "child", "one", "../bad", "open private").is_empty());
        assert!(
            text(
                &mut children,
                "item/reasoning/textDelta",
                json!({
                    "threadId": "child", "turnId": "one", "itemId": "a", "delta": "private",
                })
            )
            .is_empty()
        );
        assert!(
            text(
                &mut children,
                "item/completed",
                json!({
                    "threadId": "child", "turnId": "one",
                    "item": {"type": "reasoning", "id": "a", "text": "private"},
                })
            )
            .is_empty()
        );
        for params in [
            json!({"threadId": "child", "turnId": "one", "itemId": "different",
                "item": {"type": "agentMessage", "id": "a", "text": "open private"}}),
            json!({"threadId": "child", "turnId": "one", "turn": {"id": "wrong-turn"},
                "item": {"type": "agentMessage", "id": "a", "text": "open private"}}),
        ] {
            assert!(text(&mut children, "item/completed", params).is_empty());
        }
        assert_eq!(
            final_text(&mut children, "child", "one", "a", "open safely"),
            output("child", " safely")
        );
        assert_eq!(
            delta(&mut children, "child", "one", "b", "streamed prefix"),
            output("child", "streamed prefix")
        );
        for final_value in [
            "different private content",
            "streamed prefix and late private content",
        ] {
            assert!(final_text(&mut children, "child", "one", "b", final_value).is_empty());
        }
        let mut events = Vec::new();
        assert!(!children.route(
            "root",
            Some("root-turn"),
            "item/agentMessage/delta",
            &json!({
                "threadId": "root", "turnId": "root-turn", "itemId": "a", "delta": "parent",
            }),
            &mut events
        ));
        assert!(events.is_empty());
    }

    #[test]
    fn legacy_turnless_messages_are_accepted_only_until_their_provenance_is_ambiguous() {
        let mut children = family();
        start(&mut children, "child", "one");
        let legacy = |id, value| {
            json!({
                "threadId": "child", "item": {"type": "agentMessage", "id": id, "text": value},
            })
        };
        assert_eq!(
            text(&mut children, "item/completed", legacy("a", "first")),
            output("child", "first")
        );
        assert!(
            text(
                &mut children,
                "turn/completed",
                json!({
                    "threadId": "child", "turn": {"id": "one", "status": "completed"},
                })
            )
            .is_empty()
        );
        start(&mut children, "child", "one");
        assert!(final_text(&mut children, "child", "one", "b", "late").is_empty());
        start(&mut children, "child", "two");
        start(&mut children, "child", "one");
        assert!(final_text(&mut children, "child", "one", "a", "stale").is_empty());
        assert!(text(&mut children, "item/completed", legacy("b", "ambiguous")).is_empty());
        assert_eq!(
            final_text(&mut children, "child", "two", "a", "fresh"),
            output("child", "fresh")
        );

        // Before a lifecycle notice, a known child's item can still use the older shape.
        assert_eq!(
            text(
                &mut children,
                "item/completed",
                json!({
                    "threadId": "sibling", "item": {"type": "agentMessage", "id": "a", "text": "legacy"},
                })
            ),
            output("sibling", "legacy")
        );
        start(&mut children, "sibling", "one");
        assert!(text(&mut children, "item/completed", json!({
            "threadId": "sibling", "item": {"type": "agentMessage", "id": "a", "text": "legacy"},
        })).is_empty());
    }

    #[test]
    fn assistant_tracking_limits_fail_closed_without_clipping_live_deltas() {
        let mut children = family();
        start(&mut children, "child", "one");
        let full = "x".repeat(MAX_TEXT);
        for item in ["a", "b"] {
            assert_eq!(
                delta(&mut children, "child", "one", item, &full),
                output("child", &full)
            );
        }
        assert_eq!(
            delta(&mut children, "child", "one", "c", "prefix"),
            output("child", "prefix")
        );
        assert!(final_text(&mut children, "child", "one", "c", "prefix unverified").is_empty());
        assert_eq!(
            delta(&mut children, "child", "one", "a", "continued"),
            output("child", "continued")
        );
        assert!(final_text(&mut children, "child", "one", "a", "unverified").is_empty());
        assert!(delta(&mut children, "child", "one", "d", &(full.clone() + "x")).is_empty());
        assert!(final_text(&mut children, "child", "one", "d", "unknown prefix").is_empty());
        assert_eq!(
            delta(&mut children, "child", "one", "e", "stored"),
            output("child", "stored")
        );
        assert_eq!(
            final_text(&mut children, "child", "one", "e", "stored suffix"),
            output("child", " suffix")
        );

        for index in 5..MAX_ASSISTANT_ITEMS {
            assert_eq!(
                final_text(
                    &mut children,
                    "child",
                    "one",
                    &format!("item-{index}"),
                    "valid"
                ),
                output("child", "valid")
            );
        }
        assert!(delta(&mut children, "child", "one", "overflow", "untracked").is_empty());
        assert!(final_text(&mut children, "child", "one", "overflow", "untracked").is_empty());
        for index in 1..MAX_TURN_IDS {
            start(&mut children, "child", &format!("turn-{index}"));
        }
        start(&mut children, "child", "turn-overflow");
        assert!(final_text(&mut children, "child", "turn-overflow", "new", "untracked").is_empty());
        assert!(final_text(&mut children, "child", "one", "new", "stale").is_empty());
        assert!(final_text(&mut children, "child", "turn-127", "new", "stale").is_empty());
    }
}
