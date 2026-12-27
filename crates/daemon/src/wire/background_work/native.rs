//! Ephemeral rosters belong to the exact runtime turn that reported them.
use chrono::Utc;
use pilsner_providers::ProviderJob;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::broadcast;
use tokio::time::Instant;
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct Jobs(
    RwLock<BTreeMap<String, Roster>>,
    RwLock<BTreeMap<String, MockShell>>,
);

struct MockShell {
    workspace: String,
    changed_at: u64,
    ends: Instant,
    item: Value,
}

struct Roster {
    generation: Arc<()>,
    workspace: String,
    items: BTreeMap<String, Value>,
    changed_at: u64,
}

pub(crate) struct Turn<'a> {
    jobs: &'a Jobs,
    events: &'a broadcast::Sender<Value>,
    agent: &'a str,
    workspace: String,
    generation: Arc<()>,
}

impl Jobs {
    pub(crate) fn start<'a>(
        &'a self,
        agent: &'a str,
        workspace: &str,
        events: &'a broadcast::Sender<Value>,
    ) -> Turn<'a> {
        let turn = Turn {
            jobs: self,
            events,
            agent,
            workspace: workspace.to_owned(),
            generation: Arc::new(()),
        };
        let previous = self.0.write().unwrap_or_else(|e| e.into_inner()).insert(
            agent.to_owned(),
            Roster {
                generation: turn.generation.clone(),
                workspace: workspace.to_owned(),
                items: BTreeMap::new(),
                changed_at: 0,
            },
        );
        if previous.is_some_and(|roster| !roster.items.is_empty()) {
            turn.notify();
        }
        turn
    }

    pub(super) fn count(&self, agent: &str) -> usize {
        let native = self
            .0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent)
            .map_or(0, |roster| roster.items.len());
        native
            + usize::from(
                self.1
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(agent),
            )
    }

    pub(crate) fn add_waits(&self, priorities: &mut pilsner_storage::TerminalPriorities) {
        for (agent, roster) in self.0.read().unwrap_or_else(|e| e.into_inner()).iter() {
            priorities.add_agent_waits(agent, roster.changed_at, roster.items.len() as u32);
        }
        for (agent, shell) in self.1.read().unwrap_or_else(|e| e.into_inner()).iter() {
            priorities.add_agent_waits(agent, shell.changed_at, 1);
        }
    }

    pub(super) fn project(&self, agent: &str, workspace: &str) -> Vec<Value> {
        let mut items: Vec<Value> = self
            .0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent)
            .filter(|roster| roster.workspace == workspace)
            .map(|roster| roster.items.values().cloned().collect())
            .unwrap_or_default();
        if let Some(shell) = self
            .1
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent)
            .filter(|shell| shell.workspace == workspace)
        {
            items.push(shell.item.clone());
        }
        items
    }

    pub(crate) fn start_mock_shell(
        &self,
        agent: &str,
        workspace: &str,
        ms: u64,
        events: &broadcast::Sender<Value>,
    ) {
        if !(1..=120_000).contains(&ms) {
            return;
        }
        // The mock has no process to stop. Keep only one timed fixture item per
        // agent and use the host inventory poll to observe its completion.
        let mut shells = self.1.write().unwrap_or_else(|e| e.into_inner());
        if shells.len() >= 128 && !shells.contains_key(agent) {
            return;
        }
        let now = Utc::now();
        shells.insert(
            agent.to_owned(),
            MockShell {
                workspace: workspace.to_owned(),
                changed_at: now.timestamp_millis().max(0) as u64,
                ends: Instant::now() + Duration::from_millis(ms),
                item: json!({"id":Uuid::new_v4().to_string(),"kind":"shell",
                "description":"Synthetic background shell","startedAt":now.to_rfc3339()}),
            },
        );
        drop(shells);
        notify(events, agent, workspace);
    }

    pub(super) fn expire_mock_shells(&self, events: &broadcast::Sender<Value>) {
        let now = Instant::now();
        self.1
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|agent, shell| {
                if shell.ends > now {
                    true
                } else {
                    notify(events, agent, &shell.workspace);
                    false
                }
            });
    }
}

fn notify(events: &broadcast::Sender<Value>, agent: &str, workspace: &str) {
    let _ = events.send(json!({"backgroundChanged":[agent]}));
    let _ = events.send(json!({"workspaceChanged":workspace}));
}

impl Turn<'_> {
    fn notify(&self) {
        notify(self.events, self.agent, &self.workspace);
    }

    pub(crate) fn replace(&self, jobs: &[ProviderJob]) {
        let mut all = self.jobs.0.write().unwrap_or_else(|e| e.into_inner());
        let Some(roster) = all
            .get_mut(self.agent)
            .filter(|current| Arc::ptr_eq(&current.generation, &self.generation))
        else {
            return;
        };
        let mut next = BTreeMap::new();
        for job in jobs {
            // The native ID is private. Neither it nor an underlying command is a control handle.
            let mut view = roster.items.get(&job.id).cloned().unwrap_or_else(
                || json!({"id":Uuid::new_v4().to_string(), "startedAt":Utc::now().to_rfc3339()}),
            );
            view["kind"] = json!(job.kind);
            view["description"] = json!(job.description);
            next.insert(job.id.clone(), view);
        }
        if roster.items != next {
            roster.items = next;
            roster.changed_at = Utc::now().timestamp_millis().max(0) as u64;
            drop(all);
            self.notify();
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut all = self.jobs.0.write().unwrap_or_else(|e| e.into_inner());
        if all
            .get(self.agent)
            .is_some_and(|r| Arc::ptr_eq(&r.generation, &self.generation))
            && all.remove(self.agent).is_some_and(|r| !r.items.is_empty())
        {
            drop(all);
            self.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retiring_a_replaced_turn_cannot_clear_its_successor() {
        let jobs = Jobs::default();
        let (events, mut changes) = broadcast::channel(8);
        let old = jobs.start("a", "first", &events);
        let mut items = [ProviderJob {
            id: "native".into(),
            kind: "shell".into(),
            description: None,
        }];
        old.replace(&items);
        let first = jobs.project("a", "first");
        assert_eq!(
            changes.try_recv().unwrap(),
            json!({"backgroundChanged":["a"]})
        );
        assert_eq!(
            changes.try_recv().unwrap(),
            json!({"workspaceChanged":"first"})
        );
        old.replace(&items);
        assert!(changes.is_empty());
        items[0].description = Some("Started".into());
        old.replace(&items);
        let updated = jobs.project("a", "first");
        for key in ["id", "startedAt"] {
            assert_eq!(first[0][key], updated[0][key]);
        }
        let current = jobs.start("a", "second", &events);
        current.replace(&items);
        let second = jobs.project("a", "second");
        assert_ne!(first[0]["id"], second[0]["id"]);
        assert!(jobs.project("a", "first").is_empty());
        let before = changes.len();
        old.replace(&[]);
        drop(old);
        assert_eq!(changes.len(), before);
        assert_eq!(jobs.project("a", "second"), second);
        drop(current);
        assert_eq!(changes.len(), before + 2);
        assert_eq!(jobs.count("a"), 0);
    }
}
