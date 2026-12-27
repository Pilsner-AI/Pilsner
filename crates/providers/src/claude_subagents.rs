//! Bind Claude child traffic to native Agent calls within the active session.
use crate::{
    LaunchRequest, ProviderChildObservation, ProviderChildStatus, ProviderChildUpdate,
    ProviderEvent,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

const LIMIT: usize = 64;
const MESSAGES: usize = 128;

#[derive(Default)]
pub(crate) struct Subagents {
    calls: HashMap<String, Call>,
    tasks: HashMap<String, String>,
    background: HashMap<String, Background>,
}

struct Background {
    owner: String,
    tool: String,
    run: String,
    settled: bool,
}

struct Call {
    name: String,
    prompt: String,
    parent_call: Option<String>,
    identity: Option<(String, String)>,
    messages: HashSet<String>,
    saw_text: bool,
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
        request: &LaunchRequest,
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
        let nested_shell = frame["type"] == "system"
            && frame["task_type"] == "local_bash"
            && frame["owned_by_subagent"] == true;
        let known_shell = task_id.is_some_and(|id| self.background.contains_key(id));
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
            || nested_shell
            || known_shell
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
                        saw_text: false,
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
            let parent = match (&candidate.parent_call, id(&frame["parent_task_id"])) {
                (Some(parent), Some(task)) if self.tasks.get(task) == Some(parent) => self
                    .calls
                    .get(parent)
                    .and_then(|parent| parent.identity.as_ref())
                    .map(|(thread, _)| thread.clone()),
                (None, None) if frame["parent_task_id"].is_null() => Some(root.to_owned()),
                _ => None,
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
                    record.saw_text = true;
                    events.extend(
                        record.event(call, ProviderChildUpdate::TextDelta { text: text.into() }),
                    );
                }
            }
        }
        if nested_shell
            && frame["subtype"] == "task_started"
            && self.background.len() < LIMIT
            && let (Some(task), Some(owner), Some(tool), Some(run)) = (
                task_id,
                id(&frame["parent_task_id"]).and_then(|id| self.tasks.get(id)),
                id(&frame["tool_use_id"]),
                id(&frame["run_id"]),
            )
            && self.calls.get(owner).is_some_and(|record| !record.settled)
        {
            self.background
                .entry(task.into())
                .or_insert_with(|| Background {
                    owner: owner.clone(),
                    tool: tool.into(),
                    run: run.into(),
                    settled: false,
                });
        }
        if known_shell
            && frame["type"] == "system"
            && frame["subtype"] == "task_notification"
            && let Some(task) = task_id
            && let Some(background) = self.background.get_mut(task)
            && !background.settled
            && frame["tool_use_id"] == background.tool
            && frame["run_id"] == background.run
            && let Some(outcome) = frame["status"].as_str().filter(|status| {
                matches!(
                    *status,
                    "completed" | "failed" | "stopped" | "cancelled" | "canceled"
                )
            })
        {
            background.settled = true;
            if let Some(record) = self.calls.get(&background.owner)
                && !record.settled
            {
                let output = background_output(request, root, task, &frame["output_file"])
                    .unwrap_or_default();
                let summary = frame["summary"]
                    .as_str()
                    .filter(|s| {
                        !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
                    })
                    .unwrap_or("Background command");
                let summary = if outcome == "completed" {
                    summary.to_owned()
                } else {
                    format!("Background command {outcome}: {summary}")
                };
                let summary = &summary[..summary.floor_char_boundary(summary.len().min(256))];
                events.extend(record.event(
                    &background.owner,
                    ProviderChildUpdate::ClaudeBackground {
                        task: task.into(),
                        summary: summary.into(),
                        output,
                    },
                ));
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
            if status == ProviderChildStatus::Completed
                && !record.saw_text
                && let Some(text) = frame["summary"].as_str().filter(|text| {
                    !text.trim().is_empty() && text.len() <= 32 * 1024 && !text.contains('\0')
                })
            {
                events.extend(
                    record.event(&call, ProviderChildUpdate::TextDelta { text: text.into() }),
                );
            }
            record.settled = true;
            events.extend(record.event(&call, ProviderChildUpdate::Status { status }));
        }
        private
    }
}

fn background_output(
    request: &LaunchRequest,
    session: &str,
    task: &str,
    output: &Value,
) -> Option<String> {
    let base = request
        .env
        .get("CLAUDE_CODE_TMPDIR")
        .or_else(|| request.env.get("TMPDIR"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let supplied = Path::new(output.as_str()?);
    let parts = supplied
        .strip_prefix(&base)
        .ok()?
        .components()
        .collect::<Vec<_>>();
    let [
        Component::Normal(namespace),
        Component::Normal(project),
        Component::Normal(owner),
        Component::Normal(tasks),
        Component::Normal(leaf),
    ] = parts.as_slice()
    else {
        return None;
    };
    let uid = namespace.to_str()?.strip_prefix("claude-")?;
    let project_name: String = request
        .cwd
        .to_str()?
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    if uid.is_empty()
        || !uid.bytes().all(|b| b.is_ascii_digit())
        || project.to_str()? != project_name
        || *owner != session
        || *tasks != "tasks"
        || leaf.to_str()? != format!("{task}.output")
    {
        return None;
    }
    let path = fs::canonicalize(&base)
        .ok()?
        .join(namespace)
        .join(project)
        .join(owner)
        .join(tasks)
        .join(leaf);
    let before = path.symlink_metadata().ok()?;
    if !before.is_file() || before.len() > 4096 || fs::canonicalize(&path).ok()? != path {
        return None;
    }
    let file = fs::File::open(&path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let after = file.metadata().ok()?;
        if after.nlink() != 1 || after.dev() != before.dev() || after.ino() != before.ino() {
            return None;
        }
    }
    let mut text = String::new();
    file.take(4097).read_to_string(&mut text).ok()?;
    (text.len() <= 4096 && !text.contains('\0')).then_some(text)
}
