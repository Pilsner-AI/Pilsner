//! Provider-neutral decisions. Native option IDs never leave this module.
use crate::{Provider, ProviderError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    str::FromStr,
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

const MAX_PENDING: usize = 8;
const MAX_CALLBACKS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PermissionId(uuid::Uuid);

impl fmt::Display for PermissionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for PermissionId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse().map(Self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionChoice {
    AllowOnce,
    Deny,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    Command,
    FileChange,
    Tool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionReason {
    Explicit,
    Timeout,
    NoListener,
    Cancelled,
    ProviderEnded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub id: PermissionId,
    pub provider: Provider,
    pub kind: PermissionKind,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub choices: Vec<PermissionChoice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionResolution {
    pub id: PermissionId,
    pub choice: PermissionChoice,
    pub reason: PermissionReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PermissionEvent {
    Requested { request: PermissionRequest },
    Resolved { resolution: PermissionResolution },
}

#[derive(Clone)]
pub struct PermissionListener {
    pub(crate) events: mpsc::Sender<PermissionEvent>,
    timeout: Duration,
}

impl PermissionListener {
    /// Use a channel of capacity at least two. Each live request reserves
    /// space for its resolution before the request is sent.
    pub fn new(events: mpsc::Sender<PermissionEvent>, timeout: Duration) -> Self {
        Self {
            events,
            timeout: timeout.min(Duration::from_secs(600)),
        }
    }
}

pub(crate) struct Permissions {
    listener: Option<PermissionListener>,
    pending: HashMap<PermissionId, Pending>,
    seen: HashSet<String>,
    stopping: bool,
}

struct Pending {
    when: Instant,
    native_id: Value,
    options: Options,
    permit: mpsc::OwnedPermit<PermissionEvent>,
}

enum Options {
    Codex,
    Acp {
        allow_once: Option<String>,
        reject_once: Option<String>,
    },
}

impl Options {
    fn supports_allow(&self) -> bool {
        matches!(
            self,
            Self::Codex
                | Self::Acp {
                    allow_once: Some(_),
                    ..
                }
        )
    }

    fn response(&self, id: &Value, choice: PermissionChoice) -> Value {
        let result = match self {
            Self::Codex => json!({"decision": match choice {
                PermissionChoice::AllowOnce => "accept",
                PermissionChoice::Deny => "decline",
                PermissionChoice::Cancel => "cancel",
            }}),
            Self::Acp {
                allow_once,
                reject_once,
            } => {
                let option = match choice {
                    PermissionChoice::AllowOnce => allow_once.as_ref(),
                    PermissionChoice::Deny => reject_once.as_ref(),
                    PermissionChoice::Cancel => None,
                };
                if let Some(option) = option {
                    json!({"outcome":{"outcome":"selected","optionId":option}})
                } else {
                    json!({"outcome":{"outcome":"cancelled"}})
                }
            }
        };
        json!({"jsonrpc":"2.0","id":id,"result":result})
    }
}

pub(crate) struct Settlement {
    pub(crate) frame: Value,
    resolution: PermissionResolution,
    permit: Option<mpsc::OwnedPermit<PermissionEvent>>,
}

impl Settlement {
    pub(crate) fn delivered(mut self) {
        if let Some(permit) = self.permit.take() {
            permit.send(PermissionEvent::Resolved {
                resolution: self.resolution.clone(),
            });
        }
    }
}

impl Drop for Settlement {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            permit.send(PermissionEvent::Resolved {
                resolution: PermissionResolution {
                    id: self.resolution.id,
                    choice: PermissionChoice::Cancel,
                    reason: PermissionReason::ProviderEnded,
                },
            });
        }
    }
}

impl Permissions {
    pub(crate) fn new(listener: Option<PermissionListener>) -> Self {
        Self {
            listener,
            pending: HashMap::new(),
            seen: HashSet::new(),
            stopping: false,
        }
    }

    pub(crate) fn interactive(&self) -> bool {
        self.listener
            .as_ref()
            .is_some_and(|l| !l.events.is_closed() && !l.timeout.is_zero())
    }

    pub(crate) fn listener_watch(&self) -> Option<mpsc::Sender<PermissionEvent>> {
        (!self.pending.is_empty())
            .then(|| self.listener.as_ref().map(|l| l.events.clone()))
            .flatten()
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.when).min()
    }

    /// Returns the immediate native reply, or None when the provider must wait
    /// for an operator (or repeated an already handled native request).
    pub(crate) fn request(
        &mut self,
        provider: Provider,
        method: &str,
        id: &Value,
        params: &Value,
        current_session: bool,
    ) -> Option<Value> {
        let native_key = match id {
            Value::String(s) if !s.is_empty() && s.len() <= 512 => id.to_string(),
            Value::Number(n) if n.is_i64() || n.is_u64() => id.to_string(),
            _ => {
                return Some(
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid callback ID"}}),
                );
            }
        };
        let (kind, title, detail, options) = match (provider, method) {
            (Provider::Codex, "item/commandExecution/requestApproval") => {
                let detail = string(params, "command").or_else(|| {
                    params
                        .pointer("/networkApprovalContext/host")
                        .and_then(Value::as_str)
                });
                (
                    PermissionKind::Command,
                    "Approve command execution".to_owned(),
                    detail.map(display),
                    Options::Codex,
                )
            }
            (Provider::Codex, "item/fileChange/requestApproval") => {
                let detail = string(params, "reason").or_else(|| string(params, "grantRoot"));
                (
                    PermissionKind::FileChange,
                    "Approve file changes".to_owned(),
                    detail.map(display),
                    Options::Codex,
                )
            }
            (Provider::Acp, "session/request_permission") => {
                let tool = &params["toolCall"];
                let kind = match tool["kind"].as_str() {
                    Some("execute") => PermissionKind::Command,
                    Some("edit" | "delete" | "move") => PermissionKind::FileChange,
                    _ => PermissionKind::Tool,
                };
                let title = string(tool, "title")
                    .map(display)
                    .unwrap_or_else(|| "Approve tool action".into());
                let mut allow_once = singleton_option(&params["options"], "allow_once");
                let reject_once = singleton_option(&params["options"], "reject_once");
                // A request without a stable tool identifier cannot carry
                // a user approval, even if it advertises an allow option.
                if string(tool, "toolCallId").is_none() {
                    allow_once = None;
                }
                (
                    kind,
                    title,
                    None,
                    Options::Acp {
                        allow_once,
                        reject_once,
                    },
                )
            }
            _ => {
                return Some(
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported provider callback"}}),
                );
            }
        };
        if self.stopping || !current_session || self.seen.len() >= MAX_CALLBACKS {
            return Some(options.response(id, PermissionChoice::Cancel));
        }
        if !self.seen.insert(native_key) {
            return None;
        }
        let fallback = || Some(options.response(id, PermissionChoice::Deny));
        let Some(listener) = &self.listener else {
            return fallback();
        };
        if listener.timeout.is_zero() || self.pending.len() >= MAX_PENDING {
            return fallback();
        }
        let Ok(request_permit) = listener.events.clone().try_reserve_owned() else {
            return fallback();
        };
        let Ok(resolution_permit) = listener.events.clone().try_reserve_owned() else {
            return fallback();
        };
        let normalized = PermissionId(uuid::Uuid::new_v4());
        let mut choices = Vec::with_capacity(3);
        if options.supports_allow() {
            choices.push(PermissionChoice::AllowOnce);
        }
        choices.extend([PermissionChoice::Deny, PermissionChoice::Cancel]);
        self.pending.insert(
            normalized,
            Pending {
                when: Instant::now() + listener.timeout,
                native_id: id.clone(),
                options,
                permit: resolution_permit,
            },
        );
        request_permit.send(PermissionEvent::Requested {
            request: PermissionRequest {
                id: normalized,
                provider,
                kind,
                title,
                detail,
                choices,
            },
        });
        None
    }

    pub(crate) fn resolve(
        &mut self,
        id: PermissionId,
        choice: PermissionChoice,
    ) -> Result<Settlement, ProviderError> {
        let item = self
            .pending
            .get(&id)
            .ok_or(ProviderError::UnknownPermission)?;
        if item.when <= Instant::now() || !self.interactive() {
            return Err(ProviderError::UnknownPermission);
        }
        if choice == PermissionChoice::AllowOnce && !item.options.supports_allow() {
            return Err(ProviderError::UnsupportedPermissionChoice);
        }
        Ok(self
            .settle(id, choice, PermissionReason::Explicit)
            .expect("validated pending request"))
    }

    pub(crate) fn expire(&mut self) -> Vec<Settlement> {
        let now = Instant::now();
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(id, p)| (p.when <= now).then_some(*id))
            .collect();
        ids.into_iter()
            .filter_map(|id| self.settle(id, PermissionChoice::Deny, PermissionReason::Timeout))
            .collect()
    }

    pub(crate) fn cancel_all(&mut self, reason: PermissionReason) -> Vec<Settlement> {
        let choice = match reason {
            PermissionReason::NoListener => PermissionChoice::Deny,
            _ => {
                self.stopping = true;
                PermissionChoice::Cancel
            }
        };
        let ids: Vec<_> = self.pending.keys().copied().collect();
        ids.into_iter()
            .filter_map(|id| self.settle(id, choice, reason))
            .collect()
    }

    fn settle(
        &mut self,
        id: PermissionId,
        choice: PermissionChoice,
        reason: PermissionReason,
    ) -> Option<Settlement> {
        let p = self.pending.remove(&id)?;
        Some(Settlement {
            frame: p.options.response(&p.native_id, choice),
            resolution: PermissionResolution { id, choice, reason },
            permit: Some(p.permit),
        })
    }
}

impl Drop for Permissions {
    fn drop(&mut self) {
        for (id, p) in self.pending.drain() {
            p.permit.send(PermissionEvent::Resolved {
                resolution: PermissionResolution {
                    id,
                    choice: PermissionChoice::Cancel,
                    reason: PermissionReason::ProviderEnded,
                },
            });
        }
    }
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().filter(|s| !s.trim().is_empty())
}

fn display(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(2048).collect()
}

fn singleton_option(options: &Value, kind: &str) -> Option<String> {
    let options = options.as_array()?;
    if options.len() > 32 {
        return None;
    }
    let mut candidates = options.iter().filter(|item| item["kind"] == kind);
    let name = string(candidates.next()?, "optionId")?;
    if name.len() > 256
        || candidates.next().is_some()
        || options
            .iter()
            .filter(|item| item["optionId"] == name)
            .count()
            != 1
    {
        return None;
    }
    Some(name.to_owned())
}
