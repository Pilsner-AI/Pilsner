//! Ephemeral directory of authenticated graphical sockets.
use super::{Host, access, session_frame};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

pub(super) const LIST: &str = "daemon.clients.list.request";
const FULL: &[&str] = &[
    "daemon.read",
    "daemon.manage",
    "tunnel.manage",
    "access.manage",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
    "hub.execute",
];

#[derive(Clone, Default)]
pub(crate) struct Registry(Arc<Inner>);

#[derive(Default)]
struct Inner {
    entries: Mutex<BTreeMap<String, Value>>,
    changed: watch::Sender<u64>,
}

pub(super) struct Connection {
    registry: Registry,
    id: String,
}

pub(super) fn authorized(host: &Host, actor: &access::Principal, owner: bool) -> bool {
    owner
        && actor.session.is_none()
        && matches!(
            actor.origin,
            access::Origin::Local | access::Origin::ManagedLocal | access::Origin::RecoveryLocal
        )
        && actor
            .check(host.policy.as_ref(), "connect", &Value::Null)
            .is_ok()
        && actor
            .check(host.policy.as_ref(), LIST, &Value::Null)
            .is_ok()
        && !*host.stop.borrow()
}

fn label(value: &Value, max: usize) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| {
        !s.is_empty()
            && s.len() <= max
            && !s.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
    })
}

pub(super) fn entry(hello: &Value, owner: bool, origin: access::Origin) -> Option<Value> {
    if !owner && origin != access::Origin::Password {
        return None;
    }
    let kind = hello["clientType"].as_str()?;
    if !matches!(kind, "browser" | "mobile" | "cli" | "mcp" | "hub") {
        return None;
    }
    let details = &hello["clientInfo"];
    // Legacy hosts negotiate using the wire revision before the Pilsner suffix.
    // Device lists should display the actual product version.
    let version = label(&hello["appVersion"], 48).map(|wire| {
        wire.split_once("-pilsner.")
            .filter(|(prefix, product)| {
                !product.is_empty()
                    && prefix.split('.').count() == 3
                    && prefix.split('.').all(|part| part.parse::<u32>().is_ok())
            })
            .map_or(wire, |(_, product)| product)
    });
    let platform = details["platform"].as_str().filter(|p| {
        matches!(
            *p,
            "macos" | "linux" | "windows" | "ios" | "android" | "web" | "unknown"
        )
    });
    Some(json!({
        "name":label(&details["name"], 128),
        "platform":platform, "clientType":kind, "appVersion":version,
        "transport":if owner { "local" } else { "direct" },
        "authMethod":if owner { "local" } else { "password" },
        "permissions":if owner && origin == access::Origin::Local { FULL } else { &[] },
        "connectedAt":chrono::Utc::now().to_rfc3339(), "socketCount":1,
    }))
}

impl Registry {
    pub(super) fn subscribe(&self) -> watch::Receiver<u64> {
        self.0.changed.subscribe()
    }

    pub(super) fn connect(&self, mut entry: Value) -> Option<Connection> {
        let mut entries = self.0.entries.lock().unwrap();
        if entries.len() >= 128 {
            return None;
        }
        // These public identifiers are unrelated to credentials and client IDs.
        let id = uuid::Uuid::new_v4().to_string();
        entry["sessionId"] = json!(id);
        entry["principalId"] = json!(id);
        entries.insert(id.clone(), entry);
        self.0.changed.send_modify(|n| *n = n.wrapping_add(1));
        Some(Connection {
            registry: self.clone(),
            id,
        })
    }

    fn entries(&self, current: Option<&Connection>, internal: bool) -> Vec<Value> {
        self.0
            .entries
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, entry)| {
                internal || matches!(entry["clientType"].as_str(), Some("browser" | "mobile"))
            })
            .map(|(id, entry)| {
                let mut entry = entry.clone();
                entry["isCurrentSession"] = json!(current.is_some_and(|s| s.id == *id));
                entry
            })
            .collect()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.registry.0.entries.lock().unwrap().remove(&self.id);
        self.registry
            .0
            .changed
            .send_modify(|n| *n = n.wrapping_add(1));
    }
}

#[derive(Default)]
pub(super) struct Observation(Option<(String, bool)>);

impl Observation {
    pub(super) fn observing(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn reply(
        &mut self,
        registry: &Registry,
        current: Option<&Connection>,
        request: &Value,
        allowed: bool,
    ) -> Value {
        if !allowed || !super::pairing::valid_id(&request["requestId"]) {
            return session_frame(
                "rpc_error",
                json!({
                    "requestId":request["requestId"], "requestType":LIST,
                    "code":"access_denied", "error":"Connected client directory unavailable",
                }),
            );
        }
        let internal = request["includeInternal"] == true;
        let mut payload = json!({
            "requestId":request["requestId"], "sessions":registry.entries(current, internal),
        });
        if request["observe"] == true {
            let id = uuid::Uuid::new_v4().to_string();
            payload["subscriptionId"] = json!(id);
            self.0 = Some((id, internal));
        }
        session_frame("daemon.clients.list.response", payload)
    }

    pub(super) fn changed(
        &mut self,
        registry: &Registry,
        current: Option<&Connection>,
        allowed: bool,
    ) -> Option<Value> {
        if !allowed {
            self.0 = None;
            return None;
        }
        let (id, internal) = self.0.as_ref()?;
        Some(session_frame(
            "daemon.clients.changed",
            json!({
                "subscriptionId":id, "sessions":registry.entries(current, *internal),
            }),
        ))
    }

    pub(super) fn release(&mut self, id: &str) {
        if self.0.as_ref().is_some_and(|(active, _)| active == id) {
            self.0 = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observer_only_sees_projected_profiles_and_releases_on_denial() {
        let registry = Registry::default();
        let request = json!({"requestId":"fixture","observe":true});
        let mut observer = Observation::default();
        let owner = registry
            .connect(
                entry(
                    &json!({"clientType":"browser","clientId":"private","appVersion":"0.21.3-pilsner.0.1.0",
                    "clientInfo":{"name":"Test Browser","platform":"web"},
                    "auth":{"token":"private"}}),
                    true,
                    access::Origin::Local,
                )
                .unwrap(),
            )
            .unwrap();
        let viewer = registry.connect(entry(
            &json!({"clientType":"mobile","clientInfo":{"name":"control\u{202e}","platform":"ios"},
                    "sessionPermissions":["access.manage"],"remoteIp":"192.0.2.1"}),
            false, access::Origin::Password,
        ).unwrap()).unwrap();
        let payload =
            &observer.reply(&registry, Some(&owner), &request, true)["message"]["payload"];
        let rows = payload["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .any(|row| row["isCurrentSession"] == true && row["appVersion"] == "0.1.0")
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row["isCurrentSession"] == true)
                .count(),
            1
        );
        let phone = rows
            .iter()
            .find(|row| row["clientType"] == "mobile")
            .unwrap();
        assert!(phone["name"].is_null());
        assert!(phone.get("remoteIp").is_none());
        assert_eq!(phone["permissions"], json!([]));
        assert!(!payload.to_string().contains("private"));
        drop(viewer);
        assert_eq!(observer.changed(&registry, Some(&owner), true).unwrap()
            ["message"]["payload"]["sessions"].as_array().unwrap().len(), 1);
        assert!(observer.changed(&registry, Some(&owner), false).is_none());
        assert!(!observer.observing());
    }
}
