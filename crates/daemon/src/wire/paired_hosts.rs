//! Owner-only directory of saved device grants, with explicit reachability checks.
use super::{Host, WebSocket, pairing, send, session_frame, subscriptions::Subscriptions};
use crate::access::{Origin, Principal};
use anyhow::{Result, ensure};
use pilsner_host_links::{Reachability, RegistrationSummary, Registry};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::{sync::Arc, time::Duration};
use tokio::{task::JoinSet, time::Instant};

pub(super) mod probe;

const LIST: &str = "hosts.list.request";
const UPDATE: &str = "hosts.update.request";
const REMOVE: &str = "hosts.remove.request";
const MAX_JOBS: usize = 4;
const MAX_OBSERVERS: usize = 4;
const PERIOD: Duration = Duration::from_secs(1);

pub(super) fn handles(kind: &str) -> bool {
    matches!(
        kind,
        LIST | UPDATE
            | REMOVE
            | "hosts.add.request"
            | "hosts.route.open.request"
            | "hosts.link.open.request"
    )
}

pub(super) fn authorized(h: &Host, actor: &Principal, local: bool) -> bool {
    cfg!(unix)
        && local
        && !h.remote_listener
        && h.listen.ip().is_loopback()
        && actor.origin == Origin::Local
        && actor.session.is_none()
        && !*h.stop.borrow()
        && ["connect", "host.directory", LIST]
            .into_iter()
            .all(|method| actor.check(h.policy.as_ref(), method, &Value::Null).is_ok())
}

#[derive(Clone, Copy)]
struct Problem(&'static str, &'static str);
const FORBIDDEN: Problem = Problem(
    "forbidden",
    "Local owner access to paired hosts is required.",
);
const UNSUPPORTED: Problem = Problem(
    "unsupported_capability",
    "Use a pairing invitation on the owning machine.",
);
const INVALID: Problem = Problem("invalid_request", "Invalid paired host request.");
const BUSY: Problem = Problem("busy", "Too many paired host requests or observations.");
const UNKNOWN: Problem = Problem("host_unknown", "The registration is no longer available.");
const FAILED: Problem = Problem(
    "host_directory_unavailable",
    "Cannot access the paired host directory.",
);
type Outcome<T> = std::result::Result<T, Problem>;

impl Problem {
    fn frame(self, method: &str, id: &Value) -> Value {
        session_frame(
            "rpc_error",
            json!({"requestType":method,"requestId":id,"code":self.0,"error":self.1}),
        )
    }
}

fn project(host: &RegistrationSummary) -> Value {
    // A successful on-demand call isn't a persistent transport connection.
    let mut last_online = None;
    let mut error = Value::Null;
    let status = match host.reachability {
        Some(Reachability::Disabled) => "disabled",
        Some(Reachability::RecentAttemptFailed) => {
            error =
                json!({"code":"host_unreachable","message":"The last connection attempt failed."});
            "error"
        }
        Some(Reachability::RecentlyReachable) => {
            last_online = host
                .observed_at
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            "offline"
        }
        None => "offline",
    };
    json!({
        "registrationId":host.registration_id,"serverId":host.server_id,"label":host.label,
        "source":{"id":"local-owner","key":host.server_id},"metadata":host.metadata,
        "enabled":host.enabled,"status":status,"targetDescription":"Paired host (on demand)",
        "lastOnlineAt":last_online,"nextRetryAt":null,"error":error,
    })
}

struct Patch {
    label: Option<Option<String>>,
    metadata: Option<BTreeMap<String, String>>,
    enabled: Option<bool>,
}

impl Patch {
    fn parse(value: &Value) -> Outcome<Self> {
        let fields = value.as_object().ok_or(INVALID)?;
        if fields.contains_key("connection") || fields.contains_key("replaceIdentity") {
            return Err(UNSUPPORTED);
        }
        if fields.is_empty()
            || !fields
                .keys()
                .all(|k| matches!(k.as_str(), "label" | "metadata" | "enabled"))
        {
            return Err(INVALID);
        }
        let label = match value.get("label") {
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            None => None,
            _ => return Err(INVALID),
        };
        let metadata = value
            .get("metadata")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| INVALID)?;
        let enabled = value
            .get("enabled")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?;
        Registry::validate_registration_edit(
            label.as_ref().map(|v| v.as_deref()),
            metadata.as_ref(),
        )
        .map_err(|_| INVALID)?;
        Ok(Self {
            label,
            metadata,
            enabled,
        })
    }
}

enum Operation {
    List { observe: bool },
    Update(String, Patch),
    Remove(String),
    Poll,
}

impl Operation {
    fn parse(m: &Value) -> Outcome<Self> {
        let fields = m.as_object().ok_or(INVALID)?;
        let registration = || {
            m["registrationId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 256)
                .map(str::to_owned)
                .ok_or(INVALID)
        };
        match m["type"].as_str() {
            Some(LIST)
                if fields
                    .keys()
                    .all(|key| matches!(key.as_str(), "requestId" | "type" | "observe")) =>
            {
                let observe = m
                    .get("observe")
                    .map(|v| v.as_bool().ok_or(INVALID))
                    .transpose()?
                    .unwrap_or(false);
                Ok(Self::List { observe })
            }
            Some(UPDATE) if fields.len() == 4 => {
                Ok(Self::Update(registration()?, Patch::parse(&m["patch"])?))
            }
            Some(REMOVE) if fields.len() == 3 => Ok(Self::Remove(registration()?)),
            Some(UPDATE | REMOVE | LIST) => Err(INVALID),
            _ => Err(UNSUPPORTED),
        }
    }

    fn method(&self) -> &'static str {
        match self {
            Self::List { .. } | Self::Poll => LIST,
            Self::Update(..) => UPDATE,
            Self::Remove(_) => REMOVE,
        }
    }
}

struct Request {
    id: Value,
    op: Operation,
}

struct Snapshot {
    directory: Value,
    revision: [u8; 32],
}

enum Reply {
    Directory(Snapshot),
    Changed { server: String, host: Option<Value> },
}

fn allowed(h: &Host, actor: &Principal, local: bool, method: &str, server: &str) -> bool {
    server != h.server_id
        && authorized(h, actor, local)
        && actor
            .check(h.policy.as_ref(), method, &json!({"serverId":server}))
            .is_ok()
}

impl Request {
    fn execute(&self, h: &Host, actor: &Principal, local: bool) -> Outcome<Reply> {
        use sha2::{Digest, Sha256};
        if !authorized(h, actor, local) {
            return Err(FORBIDDEN);
        }
        let path = h.home.join("identities/links");
        let entries = Registry::summaries(&path).map_err(|_| FAILED)?;
        let (id, patch) = match &self.op {
            Operation::Update(id, patch) => (id, Some(patch)),
            Operation::Remove(id) => (id, None),
            Operation::Poll | Operation::List { .. } => {
                let hosts: Vec<_> = entries
                    .iter()
                    .filter(|host| host.server_id != h.server_id)
                    .map(project)
                    .collect();
                let directory =
                    json!({"self":{"serverId":h.server_id,"label":"Pilsner"},"hosts":hosts});
                let revision =
                    Sha256::digest(serde_json::to_vec(&directory).map_err(|_| FAILED)?).into();
                return Ok(Reply::Directory(Snapshot {
                    directory,
                    revision,
                }));
            }
        };
        let server = entries
            .into_iter()
            .find(|entry| entry.registration_id == *id && entry.server_id != h.server_id)
            .ok_or(UNKNOWN)?
            .server_id;
        let method = self.op.method();
        if !allowed(h, actor, local, method, &server) {
            return Err(FORBIDDEN);
        }
        let registry = Registry::open(&path).map_err(|_| FAILED)?;
        let mut denied = false;
        let check = |actual: &str| {
            denied = actual != server || !allowed(h, actor, local, method, actual);
            ensure!(!denied, "host access revoked");
            Ok(())
        };
        let host = if let Some(patch) = patch {
            let item = registry
                .edit_registration(
                    id,
                    patch.label.as_ref().map(|v| v.as_deref()),
                    patch.metadata.clone(),
                    patch.enabled,
                    check,
                )
                .map_err(|_| if denied { FORBIDDEN } else { FAILED })?
                .ok_or(UNKNOWN)?;
            Some(project(&item))
        } else {
            if !registry
                .forget_registration(id, check)
                .map_err(|_| if denied { FORBIDDEN } else { FAILED })?
            {
                return Err(UNKNOWN);
            }
            None
        };
        Ok(Reply::Changed { server, host })
    }
}

pub(super) struct Completion {
    request: Request,
    result: Outcome<Reply>,
}

// Serialize a socket's snapshots and edits, including periodic discovery of CLI changes.
// The join handle lives on the socket so a competing WebSocket frame cannot cancel a read.
#[derive(Default)]
pub(super) struct Socket {
    pending: VecDeque<Request>,
    active: JoinSet<Completion>,
    poll_at: Option<Instant>,
}

impl Socket {
    pub(super) fn start(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
        m: &Value,
        len: usize,
    ) -> Option<Value> {
        let method = m["type"].as_str().unwrap_or_default();
        let id = &m["requestId"];
        if !pairing::valid_id(id) {
            return Some(INVALID.frame(method, &Value::Null));
        }
        if !authorized(h, actor, local) {
            return Some(FORBIDDEN.frame(method, id));
        }
        if len > 128 * 1024 {
            return Some(INVALID.frame(method, id));
        }
        let op = match Operation::parse(m) {
            Ok(op) => op,
            Err(problem) => return Some(problem.frame(method, id)),
        };
        if self.pending.len() + self.active.len() >= MAX_JOBS {
            return Some(BUSY.frame(method, id));
        }
        self.pending.push_back(Request { id: id.clone(), op });
        None
    }

    pub(super) async fn next(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        local: bool,
        observing: bool,
    ) -> Option<Completion> {
        if self.active.is_empty() {
            let request = if let Some(request) = self.pending.pop_front() {
                request
            } else if observing {
                tokio::time::sleep_until(*self.poll_at.get_or_insert_with(Instant::now)).await;
                Request {
                    id: Value::Null,
                    op: Operation::Poll,
                }
            } else {
                return std::future::pending().await;
            };
            let h = h.clone();
            let actor = actor.clone();
            self.active.spawn_blocking(move || {
                let result = request.execute(&h, &actor, local);
                Completion { request, result }
            });
        }
        self.active.join_next().await?.ok()
    }

    pub(super) async fn deliver(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
        subs: &mut Subscriptions,
        ws: &mut WebSocket,
        completion: Completion,
    ) -> Result<()> {
        let Completion { request, result } = completion;
        let method = request.op.method();
        let id = &request.id;
        let poll = matches!(request.op, Operation::Poll);
        if poll && subs.paired_hosts.is_empty() {
            return Ok(());
        }
        if !authorized(h, actor, local) {
            ensure!(subs.paired_hosts.is_empty(), "host observation revoked");
            return send(ws, FORBIDDEN.frame(method, id)).await;
        }
        match result {
            Err(problem) => {
                ensure!(!poll, "host observation unavailable");
                send(ws, problem.frame(method, id)).await?;
            }
            Ok(Reply::Changed { server, host }) => {
                self.poll_at = None;
                if !allowed(h, actor, local, method, &server) {
                    return send(ws, FORBIDDEN.frame(method, id)).await;
                }
                let frame = if let Some(host) = host {
                    session_frame("hosts.update.response", json!({"requestId":id,"host":host}))
                } else {
                    session_frame("hosts.remove.response", json!({"requestId":id}))
                };
                send(ws, frame).await?;
            }
            Ok(Reply::Directory(Snapshot {
                directory,
                revision,
            })) => {
                self.poll_at = Some(Instant::now() + PERIOD);
                if let Operation::List { observe } = request.op {
                    let mut payload = json!({"requestId":id,"directory":directory});
                    if observe {
                        if subs.full() || subs.paired_hosts.len() >= MAX_OBSERVERS {
                            return send(ws, BUSY.frame(method, id)).await;
                        }
                        let key = pilsner_domain::id("sub");
                        payload["subscriptionId"] = json!(key);
                        subs.paired_hosts.insert(key, revision);
                    }
                    send(ws, session_frame("hosts.list.response", payload)).await?;
                }
                for (key, last) in &mut subs.paired_hosts {
                    if *last != revision {
                        ensure!(authorized(h, actor, local), "host observation revoked");
                        let frame = session_frame(
                            "hosts.changed",
                            json!({"subscriptionId":key,"directory":directory}),
                        );
                        send(ws, frame).await?;
                        *last = revision;
                    }
                }
            }
        }
        Ok(())
    }
}
