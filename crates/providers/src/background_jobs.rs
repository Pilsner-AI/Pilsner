//! Native roster input only. Never retain executable metadata or emit raw roster frames.
use crate::ProviderJob;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const CLAUDE_ROSTER: &str = "background_tasks_changed";
pub(crate) const OMP_STATUS: &str = "paseo:background-work";
const JOBS: usize = 64;
const LINKS: usize = JOBS * 2;
const STATUS_BYTES: usize = 32 * 1024;
const DESCRIPTION_BYTES: usize = 160;

#[derive(Default)]
pub(crate) struct Jobs {
    base: Option<Vec<ProviderJob>>,
    last: Option<Vec<ProviderJob>>,
    task_tools: BTreeMap<String, String>,
    monitors: BTreeSet<String>,
    commands: BTreeMap<String, String>,
}

fn token(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
    })
}

fn clean_description(item: &Value, value: &Value) -> Option<String> {
    let description = value.as_str()?.trim();
    if description.is_empty()
        || description.len() > DESCRIPTION_BYTES
        || description.chars().any(char::is_control)
    {
        return None;
    }
    if item["command"]
        .as_str()
        .is_some_and(|command| !command.trim().is_empty() && description.contains(command.trim()))
    {
        return None;
    }
    if item["args"].as_array().is_some_and(|args| {
        args.iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .any(|arg| !arg.is_empty() && description.contains(arg))
    }) {
        return None;
    }
    Some(description.to_owned())
}

fn parse_rows(
    rows: &Value,
    id_field: &str,
    kind_field: &str,
    normalize: impl Fn(&Value, &str) -> Option<(&'static str, Option<String>)>,
) -> Option<Vec<ProviderJob>> {
    let rows = rows.as_array().filter(|rows| rows.len() <= JOBS)?;
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for row in rows {
        let id = token(&row[id_field])?;
        let kind = token(&row[kind_field])?;
        if !seen.insert(id) {
            return None;
        }
        if let Some((kind, description)) = normalize(row, kind) {
            items.push(ProviderJob {
                id: id.into(),
                kind: kind.into(),
                description,
                owned_command: None,
            });
        }
    }
    items.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Some(items)
}

fn monitor_block(block: &Value) -> bool {
    block["type"] == "tool_use" && block["name"] == "Monitor"
}

pub(crate) fn claude_job_metadata(frame: &Value) -> bool {
    match frame["type"].as_str() {
        Some("system") => frame["subtype"] == "task_started",
        Some("assistant") => frame
            .pointer("/message/content")
            .and_then(Value::as_array)
            .is_some_and(|blocks| blocks.iter().any(monitor_block)),
        Some("stream_event") if frame["event"]["type"] == "content_block_start" => {
            monitor_block(&frame["event"]["content_block"])
        }
        _ => false,
    }
}

impl Jobs {
    pub(crate) fn has_jobs(&self) -> bool {
        self.last.as_ref().is_some_and(|items| !items.is_empty())
    }

    pub(crate) fn has_stoppable_job(&self, id: &str) -> bool {
        self.last.as_ref().is_some_and(|items| {
            items
                .iter()
                .any(|job| job.id == id && job.owned_command.is_some())
        })
    }

    fn change(&mut self, items: Vec<ProviderJob>) -> Option<Vec<ProviderJob>> {
        if self.last.as_ref() == Some(&items) {
            return None;
        }
        self.last = Some(items.clone());
        Some(items)
    }

    fn claude_snapshot(&mut self) -> Option<Vec<ProviderJob>> {
        let mut items = self.base.clone()?;
        for item in &mut items {
            if let Some(tool) = self.task_tools.get(&item.id) {
                item.owned_command = self.commands.get(tool).cloned();
            }
            if item.kind == "shell"
                && self
                    .task_tools
                    .get(&item.id)
                    .is_some_and(|tool| self.monitors.contains(tool))
            {
                item.kind = "monitor".into();
            }
        }
        self.change(items)
    }

    pub(crate) fn claude_roster(&mut self, frame: &Value) -> Option<Vec<ProviderJob>> {
        let items = parse_rows(&frame["tasks"], "task_id", "task_type", |row, kind| {
            if !row["parent_task_id"].is_null() || row["owned_by_subagent"] == true {
                return None;
            }
            let kind = match kind {
                "local_agent" | "local_workflow" => return None,
                "local_bash" => "shell",
                _ => "other",
            };
            Some((kind, clean_description(row, &row["description"])))
        })?;
        self.base = Some(items);
        self.claude_snapshot()
    }

    pub(crate) fn claude_metadata(&mut self, frame: &Value) -> Option<Vec<ProviderJob>> {
        let changed = match frame["type"].as_str() {
            Some("system") if frame["subtype"] == "task_started" => {
                let id = token(&frame["task_id"])?;
                let tool = token(&frame["tool_use_id"])?;
                if self.task_tools.len() == LINKS || self.task_tools.contains_key(id) {
                    false
                } else {
                    self.task_tools.insert(id.into(), tool.into());
                    true
                }
            }
            Some("assistant") => {
                let blocks = frame.pointer("/message/content")?.as_array()?;
                let mut changed = false;
                for block in blocks {
                    changed |= self.monitor(block);
                    if frame["parent_tool_use_id"].is_null()
                        && block["type"] == "tool_use"
                        && (block["name"] == "Monitor"
                            || (block["name"] == "Bash"
                                && block["input"]["run_in_background"] == true))
                        && let Some(id) = token(&block["id"])
                        && let Some(command) = block["input"]["command"].as_str().filter(|s| {
                            !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
                        })
                        && self.commands.len() < LINKS
                        && !self.commands.contains_key(id)
                    {
                        self.commands.insert(id.to_owned(), command.to_owned());
                        changed = true;
                    }
                }
                changed
            }
            Some("stream_event") if frame["event"]["type"] == "content_block_start" => {
                self.monitor(&frame["event"]["content_block"])
            }
            _ => false,
        };
        if changed {
            self.claude_snapshot()
        } else {
            None
        }
    }

    fn monitor(&mut self, block: &Value) -> bool {
        monitor_block(block)
            && self.monitors.len() < LINKS
            && token(&block["id"]).is_some_and(|id| self.monitors.insert(id.into()))
    }

    pub(crate) fn omp_roster(&mut self, frame: &Value) -> Option<Vec<ProviderJob>> {
        let text = frame["statusText"]
            .as_str()
            .filter(|text| text.len() <= STATUS_BYTES)?;
        let message: Value = serde_json::from_str(text).ok()?;
        if message["v"].as_u64() != Some(1) {
            return None;
        }
        // An invalid member invalidates the entire roster, including excluded job types.
        let rows = message["jobs"]
            .as_array()
            .filter(|rows| rows.len() <= JOBS)?;
        if rows.iter().any(|row| {
            !row["label"].is_string()
                || row.get("intent").is_some_and(|value| !value.is_string())
                || row.get("command").is_some_and(|value| !value.is_string())
        }) {
            return None;
        }
        let items = parse_rows(&message["jobs"], "id", "type", |row, kind| {
            let kind = match kind {
                "task" => return None,
                "bash" => "shell",
                "monitor" => "monitor",
                _ => "other",
            };
            let description = clean_description(row, &row["intent"]).or_else(|| {
                // The OMP Bash label can be the command when no intent was given.
                if kind == "shell" && row["command"].as_str().is_none_or(|s| s.trim().is_empty()) {
                    None
                } else {
                    clean_description(row, &row["label"])
                }
            });
            Some((kind, description))
        })?;
        self.change(items)
    }
}

/// A roster is never authority to bind or switch the provider's session.
pub(crate) fn matches_session(frame: &Value, field: &str, expected: Option<&str>) -> bool {
    match frame.get(field) {
        None => true,
        Some(value) => value
            .as_str()
            .is_some_and(|id| !id.is_empty() && expected == Some(id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LaunchRequest, Provider, ProviderEvent, protocol::Session};
    use serde_json::json;

    fn session(provider: Provider) -> Session {
        let mut request = LaunchRequest::new(provider, "/fixture", "not executed");
        request.session_id = Some("session-main".into());
        Session::new(request, None, None)
    }

    fn normalized(session: &mut Session, frame: Value) -> Vec<ProviderEvent> {
        let next = session.process(frame).unwrap();
        assert!(next.terminal.is_none());
        assert!(next.writes.is_empty());
        next.events
    }

    fn item(id: &str, kind: &str, description: Option<&str>) -> ProviderJob {
        ProviderJob {
            id: id.into(),
            kind: kind.into(),
            description: description.map(str::to_owned),
            owned_command: None,
        }
    }

    fn claude(tasks: Value) -> Value {
        json!({"type":"system","subtype":CLAUDE_ROSTER,"session_id":"session-main","tasks":tasks})
    }

    #[test]
    fn claude_roster_is_atomic_private_and_session_bound() {
        let mut session = session(Provider::Claude);
        let rows = json!([
            {"task_id":"shell_1","task_type":"local_bash","description":"  Build fixture  ",
             "command":"fixture private shell","args":["fixture-private"]},
            {"task_id":"agent_1","task_type":"local_agent","description":"excluded"},
            {"task_id":"flow_1","task_type":"local_workflow"},
            {"task_id":"job_2","task_type":"remote_job","description":"fixture-private",
             "args":["fixture-private"]}
        ]);
        let report = ProviderEvent::BackgroundWork {
            items: vec![
                item("job_2", "other", None),
                item("shell_1", "shell", Some("Build fixture")),
            ],
        };
        assert_eq!(normalized(&mut session, claude(rows.clone())), [report]);
        let mut reversed = rows.as_array().unwrap().clone();
        reversed.reverse();
        assert!(normalized(&mut session, claude(json!(reversed))).is_empty());
        let mut spoof = claude(json!([]));
        spoof["session_id"] = json!("different");
        assert!(normalized(&mut session, spoof).is_empty());
        let mut spoof = claude(json!([]));
        spoof["type"] = json!("assistant");
        assert!(normalized(&mut session, spoof).is_empty());
        assert!(normalized(&mut session, claude(json!(null))).is_empty());
        assert!(
            normalized(
                &mut session,
                claude(json!([
                    {"task_id":"duplicate","task_type":"local_agent"},
                    {"task_id":"duplicate","task_type":"local_bash"}
                ]))
            )
            .is_empty()
        );
        assert!(
            normalized(
                &mut session,
                claude(json!([{"task_id":"invalid / id","task_type":"local_bash"}]))
            )
            .is_empty()
        );
        let oversized: Vec<_> = (0..65)
            .map(|i| json!({"task_id":format!("job-{i}"),"task_type":"local_bash"}))
            .collect();
        assert!(normalized(&mut session, claude(json!(oversized))).is_empty());
        assert!(
            normalized(&mut session, claude(rows)).is_empty(),
            "invalid roster cleared prior state"
        );
        assert_eq!(
            normalized(&mut session, claude(json!([]))),
            [ProviderEvent::BackgroundWork { items: vec![] }]
        );
        assert!(normalized(&mut session, claude(json!([]))).is_empty());
    }

    #[test]
    fn claude_monitor_requires_matching_native_provenance() {
        let mut session = session(Provider::Claude);
        let tasks =
            json!([{"task_id":"watch","task_type":"local_bash","description":"Watch fixture"}]);
        let snapshot = |kind| ProviderEvent::BackgroundWork {
            items: vec![item("watch", kind, Some("Watch fixture"))],
        };
        assert_eq!(
            normalized(&mut session, claude(tasks.clone())),
            [snapshot("shell")]
        );
        let started = json!({"type":"system","subtype":"task_started","task_id":"watch","tool_use_id":"tool-1","session_id":"session-main"});
        assert!(normalized(&mut session, started).is_empty());
        let monitor = json!({"type":"stream_event","session_id":"session-main","event":{
            "type":"content_block_start","content_block":{"type":"tool_use","name":"Monitor","id":"tool-1"}}});
        let mut spoof = monitor.clone();
        spoof["session_id"] = json!("different");
        assert!(
            normalized(&mut session, spoof)
                .iter()
                .all(|e| !matches!(e, ProviderEvent::BackgroundWork { .. }))
        );
        assert_eq!(
            normalized(&mut session, monitor.clone()),
            [snapshot("monitor")]
        );
        assert!(
            normalized(&mut session, monitor)
                .iter()
                .all(|e| !matches!(e, ProviderEvent::BackgroundWork { .. }))
        );
        assert!(normalized(&mut session, claude(tasks)).is_empty());
    }

    fn omp(jobs: Value) -> Value {
        json!({"type":"extension_ui_request","id":"status-1","method":"setStatus","statusKey":OMP_STATUS,
            "statusText":json!({"v":1,"jobs":jobs}).to_string()})
    }

    #[test]
    fn omp_roster_uses_the_supported_status_extension_only() {
        let mut session = session(Provider::Omp);
        let rows = json!([
            {"id":"bg.1:native","type":"bash","label":"fixture private shell","command":"fixture private shell",
             "intent":"Run the fixture"},
            {"id":"bg_2","type":"bash","label":"fixture private other","command":"fixture private other"},
            {"id":"bg_3","type":"bash","label":"opaque shell executable"},
            {"id":"task-a","type":"task","label":"excluded"}
        ]);
        let mut spoof = omp(rows.clone());
        spoof["method"] = json!("notify");
        assert!(normalized(&mut session, spoof).is_empty());
        let mut pi = self::session(Provider::Pi);
        assert!(normalized(&mut pi, omp(rows.clone())).is_empty());
        assert_eq!(
            normalized(&mut session, omp(rows.clone())),
            [ProviderEvent::BackgroundWork {
                items: vec![
                    item("bg.1:native", "shell", Some("Run the fixture")),
                    item("bg_2", "shell", None),
                    item("bg_3", "shell", None)
                ],
            }]
        );
        let mut wrong_version = omp(json!([]));
        wrong_version["statusText"] = json!("{\"v\":2,\"jobs\":[]}");
        assert!(normalized(&mut session, wrong_version).is_empty());
        assert!(normalized(&mut session, omp(json!([{"id":"bad","type":"bash"}]))).is_empty());
        assert!(
            normalized(
                &mut session,
                omp(json!([
                    {"id":"duplicate","type":"bash","label":"fixture"},
                    {"id":"duplicate","type":"task","label":"fixture"},
                ]))
            )
            .is_empty()
        );
        assert!(normalized(&mut session, omp(rows)).is_empty());
        assert_eq!(
            normalized(&mut session, omp(json!([]))),
            [ProviderEvent::BackgroundWork { items: vec![] }]
        );
    }
}
