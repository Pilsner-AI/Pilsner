//! Pinned Paseo mobile push registration message shapes (FSL-1.1-ALv2).
use super::{Host, Origin, session_frame};
use crate::{access::Principal, mobile_push::Authority, password, tailscale};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) const REGISTER: &str = "register_push_token";
pub(super) const UNREGISTER: &str = "push.unregister.request";
const MAX_FRAME: usize = 16 * 1024;

pub(super) fn authorized(host: &Host, principal: &Principal, mobile: bool) -> bool {
    cfg!(unix)
        && mobile
        && matches!(principal.origin, Origin::Local | Origin::Password)
        && principal
            .check(host.policy.as_ref(), "workspace.read", &Value::Null)
            .is_ok()
}

pub(super) struct Socket {
    proven: Option<[u8; 32]>,
    lease: Option<password::Lease>,
    ingress: Option<tailscale::Ingress>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    enabled: Option<bool>,
    events: Option<Events>,
    plugins: Option<Plugins>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Events {
    agent_permission: Option<bool>,
    agent_error: Option<bool>,
    agent_finished: Option<bool>,
    terminal_needs_input: Option<bool>,
    terminal_finished: Option<bool>,
    workflow_review: Option<bool>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plugins {
    enabled: Option<bool>,
    muted: Option<Vec<String>>,
}

impl Preferences {
    fn normalized(self) -> Option<Value> {
        let events = self.events.unwrap_or(Events {
            agent_permission: None,
            agent_error: None,
            agent_finished: None,
            terminal_needs_input: None,
            terminal_finished: None,
            workflow_review: None,
        });
        let plugins = self.plugins.unwrap_or(Plugins {
            enabled: None,
            muted: None,
        });
        let mut muted = plugins.muted.unwrap_or_default();
        if muted.len() > 64
            || muted.iter().any(|id| {
                let id = id.trim();
                id.len() > 128
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.:@/".contains(&b))
            })
        {
            return None;
        }
        muted = muted
            .into_iter()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .collect();
        muted.sort_unstable();
        muted.dedup();
        Some(json!({
            "enabled":self.enabled.unwrap_or(true),
            "events":{
                "agentPermission":events.agent_permission.unwrap_or(true),
                "agentError":events.agent_error.unwrap_or(true),
                "agentFinished":events.agent_finished.unwrap_or(false),
                "terminalNeedsInput":events.terminal_needs_input.unwrap_or(true),
                "terminalFinished":events.terminal_finished.unwrap_or(false),
                "workflowReview":events.workflow_review.unwrap_or(false),
            },
            "plugins":{"enabled":plugins.enabled.unwrap_or(true),"muted":muted}
        }))
    }
}

fn fingerprint(value: &Value, legacy_revocation: bool) -> Option<[u8; 32]> {
    let token = value.as_str()?.trim();
    let valid = if let Some(inner) = token.strip_prefix("apns:") {
        (64..=512).contains(&inner.len())
            && inner.len() % 2 == 0
            && inner
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    } else if let Some(inner) = token.strip_prefix("fcm:") {
        (1..=4096).contains(&inner.len())
            && inner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_:".contains(&b))
    } else if legacy_revocation {
        token
            .strip_prefix("ExpoPushToken[")
            .or_else(|| token.strip_prefix("ExponentPushToken["))
            .and_then(|inner| inner.strip_suffix(']'))
            .is_some_and(|inner| {
                (1..=240).contains(&inner.len())
                    && inner
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
    } else {
        false
    };
    valid.then(|| hash(&[b"pilsner.mobile-push.token.v1", token.as_bytes()]))
}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut state = Sha256::new();
    for part in parts {
        state.update((part.len() as u64).to_be_bytes());
        state.update(part);
    }
    state.finalize().into()
}

impl Socket {
    pub(super) fn new(lease: Option<password::Lease>, ingress: Option<tailscale::Ingress>) -> Self {
        Self {
            proven: None,
            lease,
            ingress,
        }
    }

    pub(super) async fn receive(
        &mut self,
        host: &Host,
        principal: &Principal,
        mobile: bool,
        client_id: &str,
        message: &Value,
        frame_len: usize,
    ) -> Option<Value> {
        let register = message["type"] == REGISTER;
        let request = message["requestId"].as_str().filter(|id| {
            !id.is_empty()
                && id.len() <= 256
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:. ".contains(&b))
        });
        let id = request.map_or(Value::Null, |id| json!(id));
        let failure = |code: &str, error: &str| {
            Some(session_frame(
                "rpc_error",
                json!({"requestId":request.unwrap_or_default(),
                    "requestType":if register { REGISTER } else { UNREGISTER },
                    "code":code,"error":error}),
            ))
        };
        let invalid = || failure("invalid_request", "Invalid mobile push request");
        let denied = || failure("forbidden", "Mobile push registration is unavailable");
        let mode = match principal.origin {
            Origin::Local => b"local".as_slice(),
            Origin::Password => b"password".as_slice(),
            _ => return denied(),
        };
        if !authorized(host, principal, mobile) {
            return denied();
        }
        if frame_len > MAX_FRAME
            || (!register && request.is_none())
            || message.as_object().is_none_or(|record| {
                record.keys().any(|key| {
                    !matches!(key.as_str(), "type" | "token")
                        && key != if register { "preferences" } else { "requestId" }
                })
            })
        {
            return invalid();
        }
        let Some(fingerprint) = fingerprint(&message["token"], !register) else {
            return invalid();
        };
        let owner = hash(&[
            b"pilsner.mobile-push.owner.v1",
            host.server_id.as_bytes(),
            mode,
            client_id.as_bytes(),
        ]);
        if register {
            if self.ingress.as_ref().is_some_and(|route| !route.active()) {
                return denied();
            }
            let authority = if principal.origin == Origin::Local {
                Authority::Owner
            } else {
                let Some(generation) = self
                    .lease
                    .as_ref()
                    .and_then(|lease| host.password_sessions.push_generation(lease))
                else {
                    return denied();
                };
                Authority::Password {
                    generation,
                    ingress: self.ingress.as_ref().map(tailscale::Ingress::generation),
                }
            };
            let preferences = if let Some(raw) = message.get("preferences") {
                match serde_json::from_value::<Preferences>(raw.clone())
                    .ok()
                    .and_then(Preferences::normalized)
                {
                    Some(prefs) => Some(prefs),
                    None => return invalid(),
                }
            } else {
                None
            };
            if preferences
                .as_ref()
                .is_some_and(|p| p["events"]["workflowReview"] == true)
                && !super::workflow_attention::available(
                    host,
                    principal,
                    host.listen.ip().is_loopback(),
                )
            {
                return denied();
            }
            let prior = self.proven;
            let home = host.home.clone();
            let token =
                zeroize::Zeroizing::new(message["token"].as_str().unwrap().trim().to_owned());
            if host
                .db
                .call(move |db| {
                    let sealed =
                        crate::mobile_push::seal(&home, owner, fingerprint, &token, authority)?;
                    db.register_mobile_push(
                        owner,
                        fingerprint,
                        prior,
                        &sealed,
                        preferences.as_ref(),
                        chrono::Utc::now().timestamp_millis(),
                    )
                })
                .await
                .is_err()
            {
                return denied();
            }
            self.proven = Some(fingerprint);
            None
        } else {
            if host
                .db
                .call(move |db| db.unregister_mobile_push(owner, fingerprint))
                .await
                .is_err()
            {
                return denied();
            }
            if self.proven == Some(fingerprint) {
                self.proven = None;
            }
            Some(session_frame(
                "push.unregister.response",
                json!({"requestId":id}),
            ))
        }
    }
}
