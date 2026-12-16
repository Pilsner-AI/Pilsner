//! One alert recipient per host event, independent of the logical client ID.
use super::*;
use pilsner_storage::{Agent, Event};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub(super) struct Presence(Arc<std::sync::Mutex<BTreeMap<String, Activity>>>);

#[derive(Default)]
struct Activity {
    enabled: bool,
    last: Option<i64>,
    focused: Option<String>,
}

pub(super) struct Socket {
    id: String,
    presence: Presence,
}

impl Presence {
    pub fn connect(&self) -> Socket {
        let id = pilsner_domain::id("socket");
        self.0
            .lock()
            .unwrap()
            .insert(id.clone(), Activity::default());
        Socket {
            id,
            presence: self.clone(),
        }
    }

    fn recipient(&self, agent: &str, now: i64) -> Option<String> {
        let peers = self.0.lock().unwrap();
        let mut best = None;
        for (id, state) in peers.iter().filter(|(_, p)| p.enabled) {
            let Some(at) = state.last.filter(|at| now.saturating_sub(*at) <= 180_000) else {
                continue;
            };
            if state.focused.as_deref() == Some(agent) {
                return None;
            }
            if best.is_none_or(|(last, _)| at > last) {
                best = Some((at, id));
            }
        }
        best.map(|(_, id)| id.clone())
    }
}

impl Socket {
    pub fn selected(&self, event: &Value) -> bool {
        event["recipient"].as_str() == Some(&self.id)
    }
    pub fn enable(&self, enabled: bool) {
        if let Some(state) = self.presence.0.lock().unwrap().get_mut(&self.id) {
            state.enabled = enabled;
        }
    }
    pub fn heartbeat(&self, message: &Value) {
        let Some(at) = message["lastActivityAt"]
            .as_str()
            .filter(|s| s.len() <= 64)
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        else {
            return;
        };
        let focused = message["focusedAgentId"]
            .as_str()
            .filter(|s| s.len() <= 256 && message["appVisible"] == true);
        if let Some(state) = self.presence.0.lock().unwrap().get_mut(&self.id) {
            state.last = Some(
                at.timestamp_millis()
                    .min(chrono::Utc::now().timestamp_millis()),
            );
            state.focused = focused.map(str::to_owned);
        }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.presence.0.lock().unwrap().remove(&self.id);
    }
}

#[derive(Clone)]
pub(super) struct Updates {
    events: broadcast::Sender<Value>,
    presence: Presence,
}

impl Host {
    pub(super) fn attention_updates(&self) -> Updates {
        Updates {
            events: self.events.clone(),
            presence: self.presence.clone(),
        }
    }
}

impl Updates {
    fn raise(&self, agent: &Agent, reason: &str, at: &str) {
        if agent.archived || agent.background {
            return;
        }
        let recipient = self
            .presence
            .recipient(&agent.id, chrono::Utc::now().timestamp_millis());
        let _ = self.events.send(
            json!({"attentionRaised":agent.id,"workspaceId":agent.workspace_id,
            "provider":agent.provider,"reason":reason,"timestamp":at,"recipient":recipient}),
        );
    }

    // Read the marker in the same serialized database task as the committed
    // transition. A later turn or manual mark cannot change what we publish.
    pub fn terminal(&self, db: &Store, event: &Event) {
        if let Ok(agent) = db.agent(&event.agent_id)
            && let Some(reason) = &agent.attention_reason
            && agent.attention_timestamp.as_deref() == Some(event.at.as_str())
        {
            self.raise(&agent, reason, &event.at);
        }
    }

    pub fn permission(&self, db: &Store, id: &str, at: &str) {
        if let Ok(agent) = db.agent(id) {
            self.raise(&agent, "permission", at);
        }
    }

    pub fn settled(&self, db: &Store, id: &str) {
        if let Ok(agent) = db.agent(id) {
            let _ = self
                .events
                .send(json!({"attentionChanged":[id],"workspaceIds":[agent.workspace_id]}));
            if let Some(at) = agent.attention_timestamp.as_deref()
                && agent.attention_reason.as_deref() == Some("finished")
            {
                self.raise(&agent, "finished", at);
            }
        }
    }
}
