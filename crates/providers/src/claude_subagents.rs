//! Bind Claude child traffic to native Agent calls within the active session.
use crate::{ProviderChildObservation, ProviderChildStatus, ProviderChildUpdate, ProviderEvent};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const LIMIT: usize = 64;
const MESSAGES: usize = 128;

#[derive(Default)]
pub(crate) struct Subagents {
    calls: HashMap<String, Call>,
    tasks: HashMap<String, String>,
}

struct Call {
    name: String,
    prompt: String,
    parent_call: Option<String>,
    identity: Option<(String, String)>,
    messages: HashSet<String>,
    settled: bool,
}

fn id(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        (1..=96).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}

impl Call {
    fn event(&self, call: &str, update: ProviderChildUpdate) -> Option<ProviderEvent> {
        let (thread, parent) = self.identity.as_ref()?;
        Some(ProviderEvent::ChildObserved {
            observation: ProviderChildObservation {
                thread_id: thread.clone(),
                parent_thread_id: parent.clone(),
                call_id: call.into(),
                update,
            },
        })
    }
}

impl Subagents {
    pub(crate) fn route(
        &mut self,
        root: &str,
        frame: &Value,
        events: &mut Vec<ProviderEvent>,
    ) -> bool {
        let native_call = |block: &Value| {
            block["type"] == "tool_use" && matches!(block["name"].as_str(), Some("Agent" | "Task"))
        };
        let blocks = frame["message"]["content"].as_array();
        let assistant = frame["type"] == "assistant";
        let spawn = assistant && blocks.is_some_and(|blocks| blocks.iter().any(native_call));
        let task_id = id(&frame["task_id"]);
        let task_call = task_id.and_then(|id| self.tasks.get(id)).cloned();
        let agent_task = frame["type"] == "system" && frame["task_type"] == "local_agent";
        let related = frame["type"] == "user"
            && blocks.is_some_and(|blocks| {
                blocks.iter().any(|block| {
                    block["type"] == "tool_result"
                        && id(&block["tool_use_id"]).is_some_and(|id| self.calls.contains_key(id))
                })
            });
        let nested = id(&frame["parent_tool_use_id"]);
        let private = spawn
            || task_call.is_some()
            || agent_task
            || related
            || !frame["parent_tool_use_id"].is_null()
            || frame["type"] == "stream_event" && native_call(&frame["event"]["content_block"]);
        if !private || frame["session_id"] != root {
            return private;
        }
        if spawn && let Some(blocks) = blocks {
            for block in blocks.iter().filter(|block| native_call(block)) {
                let (Some(call), Some(name), Some(prompt)) = (
                    id(&block["id"]),
                    id(&block["input"]["name"]).or(Some("Claude-subagent")),
                    block["input"]["prompt"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0')),
                ) else {
                    continue;
                };
                if self.calls.len() < LIMIT
                    && (nested.is_none()
                        || nested.is_some_and(|id| {
                            self.calls
                                .get(id)
                                .is_some_and(|parent| parent.identity.is_some() && !parent.settled)
                        }))
                {
                    self.calls.entry(call.into()).or_insert_with(|| Call {
                        name: name.into(),
                        prompt: prompt.into(),
                        parent_call: nested.map(str::to_owned),
                        identity: None,
                        messages: HashSet::new(),
                        settled: false,
                    });
                }
            }
        }
        if agent_task
            && frame["subtype"] == "task_started"
            && let (Some(task), Some(call)) = (task_id, id(&frame["tool_use_id"]))
            && !self.tasks.contains_key(task)
            && let Some(candidate) = self.calls.get(call)
            && candidate.identity.is_none()
        {
            let parent = match candidate.parent_call.as_ref() {
                Some(parent) => self
                    .calls
                    .get(parent)
                    .and_then(|parent| parent.identity.as_ref())
                    .map(|(thread, _)| thread.clone()),
                None => Some(root.to_owned()),
            };
            if let Some(parent) = parent {
                let record = self.calls.get_mut(call).unwrap();
                record.identity = Some((format!("claude:{root}:{task}"), parent));
                events.extend(record.event(
                    call,
                    ProviderChildUpdate::ClaudeAgentStarted {
                        name: record.name.clone(),
                        prompt: record.prompt.clone(),
                    },
                ));
                self.tasks.insert(task.into(), call.into());
            }
        }
        if assistant
            && let (Some(call), Some(blocks), Some(uuid)) = (nested, blocks, id(&frame["uuid"]))
            && let Some(record) = self.calls.get_mut(call)
            && record.identity.is_some()
            && !record.settled
            && record.messages.len() < MESSAGES
            && record.messages.insert(uuid.into())
        {
            for block in blocks.iter().filter(|block| block["type"] == "text") {
                if let Some(text) = block["text"].as_str().filter(|text| {
                    !text.is_empty() && text.len() <= 32 * 1024 && !text.contains('\0')
                }) {
                    events.extend(
                        record.event(call, ProviderChildUpdate::TextDelta { text: text.into() }),
                    );
                }
            }
        }
        if frame["subtype"] == "task_notification"
            && frame["type"] == "system"
            && let Some(call) = task_call
            && frame["tool_use_id"] == call
            && let Some(record) = self.calls.get_mut(&call)
            && !record.settled
            && let Some(status) = match frame["status"].as_str() {
                Some("completed") => Some(ProviderChildStatus::Completed),
                Some("failed") => Some(ProviderChildStatus::Failed),
                Some("stopped" | "canceled" | "cancelled") => Some(ProviderChildStatus::Cancelled),
                _ => None,
            }
        {
            record.settled = true;
            events.extend(record.event(&call, ProviderChildUpdate::Status { status }));
        }
        private
    }
}
