//! One alert recipient per host event, independent of the logical client ID.
use super::*;
use pilsner_storage::{Agent, Event};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub(super) struct Presence(
    Arc<std::sync::Mutex<BTreeMap<String, Activity>>>,
    pub(super) crate::wire::client_presence::Registry,
);

#[derive(Default)]
struct Activity {
    enabled: bool,
    terminals: bool,
    last: Option<i64>,
    focused: Option<String>,
    focused_terminal: Option<String>,
    mobile: bool,
    app_visible: Option<bool>,
}

impl Activity {
    fn alert_activity(&self, terminal: bool, now: i64) -> Option<i64> {
        // A still-connected phone may have suspended its JS runtime.
        let subscribed = if terminal {
            self.terminals
        } else {
            self.enabled
        };
        if !subscribed || (self.mobile && self.app_visible == Some(false)) {
            return None;
        }
        self.last.filter(|at| now.saturating_sub(*at) <= 180_000)
    }
}

pub(super) struct Socket {
    id: String,
    presence: Presence,
}

impl Presence {
    pub(super) fn agent_is_focused(&self, agent: &str) -> bool {
        let now = chrono::Utc::now().timestamp_millis();
        self.0.lock().unwrap().values().any(|activity| {
            activity.focused.as_deref() == Some(agent)
                && activity
                    .last
                    .is_some_and(|at| now.saturating_sub(at) <= 180_000)
        })
    }

    pub(super) fn connection_count(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    #[cfg(unix)]
    pub(super) fn has_recent_subscriber(&self, terminal: bool) -> bool {
        let now = chrono::Utc::now().timestamp_millis();
        self.0
            .lock()
            .unwrap()
            .values()
            .any(|state| state.alert_activity(terminal, now).is_some())
    }

    pub fn connect(&self, mobile: bool) -> Socket {
        let id = pilsner_domain::id("socket");
        self.0.lock().unwrap().insert(
            id.clone(),
            Activity {
                mobile,
                ..Activity::default()
            },
        );
        Socket {
            id,
            presence: self.clone(),
        }
    }

    pub(super) fn terminal_recipient(&self, id: &str) -> Option<String> {
        self.recipient(id, true, chrono::Utc::now().timestamp_millis())
    }

    fn recipient(&self, target: &str, terminal: bool, now: i64) -> Option<String> {
        let peers = self.0.lock().unwrap();
        let mut best = None;
        for (id, state) in peers.iter() {
            let Some(at) = state.alert_activity(terminal, now) else {
                continue;
            };
            let focused = if terminal {
                &state.focused_terminal
            } else {
                &state.focused
            };
            if focused.as_deref() == Some(target) {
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
    pub fn enable(&self, enabled: bool, terminals: bool) {
        if let Some(state) = self.presence.0.lock().unwrap().get_mut(&self.id) {
            state.enabled = enabled;
            state.terminals = terminals;
        }
    }
    pub fn heartbeat(&self, message: &Value) -> Option<String> {
        let at = message["lastActivityAt"]
            .as_str()
            .filter(|s| s.len() <= 64)
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())?;
        let focused = message["focusedAgentId"]
            .as_str()
            .filter(|s| s.len() <= 256 && message["appVisible"] == true);
        let terminal = message["focusedTerminalId"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.len() <= 256 && message["appVisible"] == true);
        if let Some(state) = self.presence.0.lock().unwrap().get_mut(&self.id) {
            state.last = Some(
                at.timestamp_millis()
                    .min(chrono::Utc::now().timestamp_millis()),
            );
            if let Some(visible) = message["appVisible"].as_bool() {
                state.app_visible = Some(visible);
            }
            state.focused = focused.map(str::to_owned);
            state.focused_terminal = terminal.map(str::to_owned);
        }
        terminal.map(str::to_owned)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.presence.0.lock().unwrap().remove(&self.id);
    }
}

#[cfg(all(test, unix))]
#[test]
fn mobile_visibility_switches_alerts_without_silencing_desktop() {
    let presence = Presence::default();
    let phone = presence.connect(true);
    let desktop = presence.connect(false);
    phone.enable(true, true);
    desktop.enable(true, true);
    let now = chrono::Utc::now();
    let recent = now.timestamp_millis();
    let earlier = (now - chrono::Duration::seconds(10)).to_rfc3339();
    desktop.heartbeat(&json!({"lastActivityAt":earlier,"appVisible":false}));
    let mobile = |visible| json!({"lastActivityAt":now.to_rfc3339(),"appVisible":visible});
    phone.heartbeat(&mobile(true));
    for terminal in [false, true] {
        assert_eq!(
            presence.recipient("other", terminal, recent).as_ref(),
            Some(&phone.id)
        );
    }
    phone.heartbeat(&mobile(false));
    for terminal in [false, true] {
        assert_eq!(
            presence.recipient("other", terminal, recent).as_ref(),
            Some(&desktop.id)
        );
        assert!(presence.has_recent_subscriber(terminal));
    }
    drop(desktop);
    for terminal in [false, true] {
        assert_eq!(presence.recipient("other", terminal, recent), None);
        assert!(!presence.has_recent_subscriber(terminal));
    }
    phone.heartbeat(&mobile(true));
    for terminal in [false, true] {
        assert!(presence.has_recent_subscriber(terminal));
        assert_eq!(
            presence.recipient("other", terminal, recent).as_ref(),
            Some(&phone.id)
        );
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
        let recipient =
            self.presence
                .recipient(&agent.id, false, chrono::Utc::now().timestamp_millis());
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
