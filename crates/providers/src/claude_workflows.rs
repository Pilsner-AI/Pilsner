//! Route Claude Workflow reports to the child conversation, not the parent.
use crate::{
    LaunchRequest, ProviderChildObservation, ProviderChildStatus, ProviderChildUpdate,
    ProviderEvent,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

const MAX_WORKFLOWS: usize = 64;
const MAX_JOURNAL: usize = 256 * 1024;
const MAX_REPORT: usize = 32 * 1024;

#[derive(Default)]
pub(crate) struct Workflows {
    calls: HashSet<String>,
    tasks: HashMap<String, Task>,
}

struct Task {
    session: String,
    call: String,
    journal: Option<PathBuf>,
    settled: bool,
}

fn token(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| {
        (1..=96).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}

impl Task {
    fn parent_card(&self, status: &str) -> ProviderEvent {
        ProviderEvent::Native {
            kind: "claude_workflow_card".into(),
            payload: serde_json::json!({"callId":self.call,"status":status}),
        }
    }

    fn event(&self, task: &str, update: ProviderChildUpdate) -> ProviderEvent {
        ProviderEvent::ChildObserved {
            observation: ProviderChildObservation {
                thread_id: format!("claude:{}:{task}", self.session),
                parent_thread_id: self.session.clone(),
                call_id: self.call.clone(),
                update,
            },
        }
    }
}

impl Workflows {
    /// Return true when a frame belongs to a workflow and must stay out of the parent.
    pub(crate) fn route(
        &mut self,
        root: &str,
        frame: &Value,
        request: &LaunchRequest,
        events: &mut Vec<ProviderEvent>,
    ) -> bool {
        let tool = |value: &Value| value["type"] == "tool_use" && value["name"] == "Workflow";
        let blocks = frame["message"]["content"].as_array();
        let contains_call =
            frame["type"] == "assistant" && blocks.is_some_and(|blocks| blocks.iter().any(tool));
        let native_result = &frame["tool_use_result"];
        let workflow_result =
            frame["type"] == "user" && native_result["taskType"] == "local_workflow";
        let key = token(&frame["task_id"]);
        let is_task = frame["type"] == "system"
            && frame["subtype"]
                .as_str()
                .is_some_and(|s| s.starts_with("task_"));
        let known_task = is_task && key.is_some_and(|key| self.tasks.contains_key(key));
        let workflow_task = is_task && frame["task_type"] == "local_workflow";
        let nested = frame["parent_tool_use_id"]
            .as_str()
            .is_some_and(|id| self.calls.contains(id));
        let partial_call =
            frame["type"] == "stream_event" && tool(&frame["event"]["content_block"]);
        let private = contains_call
            || workflow_result
            || known_task
            || workflow_task
            || nested
            || partial_call;

        if !private || frame["session_id"] != root || !frame["parent_tool_use_id"].is_null() {
            return private;
        }
        if contains_call && let Some(blocks) = blocks {
            for block in blocks.iter().filter(|block| tool(block)) {
                if self.calls.len() < MAX_WORKFLOWS
                    && let Some(id) = token(&block["id"])
                {
                    self.calls.insert(id.to_owned());
                }
            }
        }
        if workflow_task
            && frame["subtype"] == "task_started"
            && let (Some(key), Some(call), Some(description)) = (
                key,
                token(&frame["tool_use_id"]),
                frame["description"].as_str(),
            )
            && self.calls.contains(call)
            && self.tasks.len() < MAX_WORKFLOWS
            && !self.tasks.contains_key(key)
            && !description.trim().is_empty()
            && description.len() <= 256
            && !description.chars().any(char::is_control)
        {
            let task = Task {
                session: root.into(),
                call: call.into(),
                journal: None,
                settled: false,
            };
            events.push(task.event(
                key,
                ProviderChildUpdate::WorkflowStarted {
                    description: description.into(),
                },
            ));
            events.push(task.parent_card("running"));
            self.tasks.insert(key.into(), task);
        }
        if workflow_result
            && let Some(task) =
                token(&native_result["taskId"]).and_then(|id| self.tasks.get_mut(id))
            && task.journal.is_none()
            && blocks.is_some_and(|blocks| {
                blocks.iter().any(|block| {
                    block["type"] == "tool_result"
                        && block["tool_use_id"] == task.call
                        && block["is_error"] != true
                })
            })
        {
            task.journal = journal_path(request, root, native_result);
        }
        if known_task
            && frame["subtype"] == "task_notification"
            && let Some((key, task)) =
                key.and_then(|key| self.tasks.get_mut(key).map(|task| (key, task)))
            && !task.settled
            && frame["tool_use_id"] == task.call
            && let Some(status) = match frame["status"].as_str() {
                Some("completed") => Some(ProviderChildStatus::Completed),
                Some("failed") => Some(ProviderChildStatus::Failed),
                Some("stopped" | "cancelled" | "canceled") => Some(ProviderChildStatus::Cancelled),
                _ => None,
            }
        {
            task.settled = true;
            if status == ProviderChildStatus::Completed
                && let Some(text) = task.journal.as_deref().and_then(report)
            {
                events.push(task.event(key, ProviderChildUpdate::TextDelta { text }));
            }
            events.push(task.event(key, ProviderChildUpdate::Status { status }));
            events.push(task.parent_card(match status {
                ProviderChildStatus::Completed => "completed",
                ProviderChildStatus::Failed => "failed",
                ProviderChildStatus::Cancelled => "canceled",
                ProviderChildStatus::Running => unreachable!(),
            }));
        }
        private
    }
}

pub(crate) fn config_dir(request: &LaunchRequest) -> Option<PathBuf> {
    request
        .env
        .get("CLAUDE_CONFIG_DIR")
        .cloned()
        .or_else(|| std::env::var("CLAUDE_CONFIG_DIR").ok())
        .map(PathBuf::from)
        .or_else(|| {
            request
                .env
                .get("HOME")
                .map(PathBuf::from)
                .or_else(std::env::home_dir)
                .map(|home| home.join(".claude"))
        })
}

fn journal_path(request: &LaunchRequest, session: &str, result: &Value) -> Option<PathBuf> {
    let config = config_dir(request)?;
    let directory = Path::new(result["transcriptDir"].as_str()?);
    let run = token(&result["runId"])?;
    if !run.starts_with("wf_") || !config.is_absolute() || !directory.is_absolute() {
        return None;
    }
    let projects = fs::canonicalize(&config).ok()?.join("projects");
    if fs::canonicalize(&projects).ok()? != projects {
        return None;
    }
    let parts = directory
        .strip_prefix(config.join("projects"))
        .ok()?
        .components()
        .collect::<Vec<_>>();
    let [
        Component::Normal(project),
        Component::Normal(id),
        Component::Normal(subagents),
        Component::Normal(workflows),
        Component::Normal(run_id),
    ] = parts.as_slice()
    else {
        return None;
    };
    if *id != session || *subagents != "subagents" || *workflows != "workflows" || *run_id != run {
        return None;
    }
    Some(
        projects
            .join(project)
            .join(session)
            .join("subagents/workflows")
            .join(run)
            .join("journal.jsonl"),
    )
}

fn report(path: &Path) -> Option<String> {
    // Refuse redirects and special files before reading a bounded native journal.
    let expected = path.symlink_metadata().ok()?;
    if fs::canonicalize(path).ok()? != path || !expected.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let actual = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
        if actual != path {
            return None;
        }
    }
    let metadata = file.metadata().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1
            || metadata.dev() != expected.dev()
            || metadata.ino() != expected.ino()
        {
            return None;
        }
    }
    if !metadata.is_file() || metadata.len() > MAX_JOURNAL as u64 {
        return None;
    }
    let mut contents = String::new();
    file.take((MAX_JOURNAL + 1) as u64)
        .read_to_string(&mut contents)
        .ok()?;
    if contents.len() > MAX_JOURNAL {
        return None;
    }
    let mut started = HashSet::new();
    let mut text = String::new();
    for line in contents.lines() {
        let row: Value = serde_json::from_str(line).ok()?;
        let Some(agent) = token(&row["agentId"]) else {
            continue;
        };
        let Some(key) = row["key"].as_str().filter(|key| key.len() <= 128) else {
            continue;
        };
        match row["type"].as_str() {
            Some("started") => {
                started.insert((agent.to_owned(), key.to_owned()));
            }
            Some("result") if started.remove(&(agent.to_owned(), key.to_owned())) => {
                let structured;
                let result = match &row["result"] {
                    Value::String(result)
                        if !result.trim().is_empty() && !result.contains('\0') =>
                    {
                        result.as_str()
                    }
                    result @ (Value::Object(_) | Value::Array(_)) => {
                        structured = serde_json::to_string_pretty(result).ok()?;
                        structured.as_str()
                    }
                    _ => continue,
                };
                if text.len() + result.len() + 2 > MAX_REPORT {
                    return None;
                }
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(result);
            }
            _ => {}
        }
    }
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;
    use serde_json::json;

    #[test]
    fn report_requires_a_scoped_journal_with_a_matching_child_result() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let dir = config.join("projects/project/root/subagents/workflows/wf_fixture");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");
        fs::write(&path, concat!(
            "{\"type\":\"result\",\"agentId\":\"foreign\",\"key\":\"a\",\"result\":\"not admitted\"}\n",
            "{\"type\":\"started\",\"agentId\":\"child\",\"key\":\"a\"}\n",
            "{\"type\":\"result\",\"agentId\":\"child\",\"key\":\"a\",\"result\":\"project report\"}\n",
        )).unwrap();
        let mut request = LaunchRequest::new(Provider::Claude, temp.path(), "fixture");
        request
            .env
            .insert("CLAUDE_CONFIG_DIR".into(), config.to_str().unwrap().into());
        let result = json!({"runId":"wf_fixture","transcriptDir":dir});
        assert_eq!(
            journal_path(&request, "root", &result).as_deref(),
            Some(path.as_path())
        );
        assert!(journal_path(&request, "foreign", &result).is_none());
        assert_eq!(report(&path).as_deref(), Some("project report"));
        #[cfg(unix)]
        {
            let other = temp.path().join("outside");
            fs::rename(&path, &other).unwrap();
            std::os::unix::fs::symlink(other, &path).unwrap();
            assert!(report(&path).is_none());
        }
    }
}
