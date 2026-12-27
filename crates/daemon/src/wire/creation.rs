//! Physical-socket observations of durable host-owned creation requests.
mod run;
mod start;
mod title;
use super::*;
pub(crate) use run::isolated_creation_gate;
pub(super) use run::provision;
pub(crate) use start::{Registered, Starts};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

pub(crate) const LIMIT: u32 = 16;
pub(super) const SUBSCRIBE: &str = "creation.subscribe.request";
pub(super) const AGENT: &str = "agent.create.request";
pub(super) const WORKSPACE: &str = "workspace.create.request";
const DENIED: &str = "Creation is unavailable for this session";
const UNAVAILABLE: &str = "Creation status unavailable; inspect the host before retrying";

pub(super) fn valid_request(request: &Value) -> bool {
    atom(&request["requestId"]).is_some()
}

pub(super) fn may_deliver(h: &Host, actor: &access::Principal, frame: &Value) -> bool {
    let payload = &frame["message"]["payload"];
    let snapshot = payload.get("creation").unwrap_or(payload);
    if snapshot.get("phase").is_none() {
        return actor
            .check(h.policy.as_ref(), "connect", &Value::Null)
            .is_ok();
    }
    readable(h, actor, snapshot)
}

fn atom(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
}
fn matches_request(snapshot: &Value, kind: &str, key: &str) -> bool {
    snapshot["kind"] == kind && snapshot["idempotencyKey"] == key
}

fn readable(h: &Host, actor: &access::Principal, snapshot: &Value) -> bool {
    let policy = h.policy.as_ref();
    let scope = json!({"kind":snapshot["kind"],"workspaceId":snapshot["workspaceId"],"agentId":snapshot["agentId"]});
    if actor.check(policy, "connect", &Value::Null).is_err()
        || actor.check(policy, SUBSCRIBE, &scope).is_err()
    {
        return false;
    }
    for (field, method) in [("workspaceId", "workspace.get"), ("agentId", "agent.get")] {
        if let Some(id) = snapshot[field].as_str() {
            let mut binding = scope.clone();
            binding["id"] = json!(id);
            if actor.check(policy, method, &binding).is_err() {
                return false;
            }
        }
    }
    true
}

#[derive(Default)]
pub(super) struct Observers(HashMap<String, Observation>);

struct Observation {
    kind: String,
    key: String,
    revision: Option<u64>,
}
impl Observers {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn release(&mut self, id: &str) {
        self.0.remove(id);
    }

    pub async fn subscribe(
        &mut self,
        h: &Host,
        actor: &access::Principal,
        m: &Value,
        full: bool,
    ) -> Value {
        let reply = |snapshot: Value, sub: Option<String>, error: Option<&str>| {
            let mut payload =
                json!({"requestId":m["requestId"], "snapshot":snapshot,"error":error});
            if let Some(id) = sub {
                payload["subscriptionId"] = json!(id);
            }
            session_frame("creation.subscribe.response", payload)
        };
        let denied = || reply(Value::Null, None, Some(DENIED));
        let Some(kind @ ("agent" | "workspace")) = m["kind"].as_str() else {
            return denied();
        };
        let Some(key) = atom(&m["idempotencyKey"]) else {
            return denied();
        };
        let subscribing = m["subscribe"] != false;
        if (subscribing && full)
            || m.get("subscribe").is_some_and(|v| !v.is_boolean())
            || actor
                .check(h.policy.as_ref(), SUBSCRIBE, &json!({"kind":kind}))
                .is_err()
        {
            return denied();
        }
        let (k, id) = (kind.to_owned(), key.to_owned());
        let Ok(snapshot) = h.db.call(move |db| db.creation_snapshot(&k, &id)).await else {
            return denied();
        };
        if let Some(value) = &snapshot
            && (!readable(h, actor, value) || retired(value))
        {
            return denied();
        }
        let sub = subscribing.then(|| {
            let id = pilsner_domain::id("sub");
            self.0.insert(
                id.clone(),
                Observation {
                    kind: kind.to_owned(),
                    key: key.to_owned(),
                    revision: snapshot.as_ref().and_then(|s| s["revision"].as_u64()),
                },
            );
            id
        });
        reply(snapshot.unwrap_or(Value::Null), sub, None)
    }

    pub async fn publish(
        &mut self,
        h: &Host,
        actor: &access::Principal,
        ws: &mut WebSocket,
        value: &Value,
    ) -> Result<()> {
        let revision = value["revision"].as_u64().context("missing revision")?;
        for (id, owner) in &mut self.0 {
            if !matches_request(value, &owner.kind, &owner.key)
                || owner.revision.is_some_and(|prior| prior >= revision)
            {
                continue;
            }
            ensure!(readable(h, actor, value), "creation access revoked");
            subscriptions::deliver(ws, update(value), id).await?;
            owner.revision = Some(revision);
        }
        Ok(())
    }
}

fn retired(value: &Value) -> bool {
    value["phase"] == "completed"
        && ((value["kind"] == "workspace" && !value["workspace"].is_object())
            || (!value["agentId"].is_null() && !value["agent"].is_object()))
}

fn update(snapshot: &Value) -> Value {
    session_frame(
        if snapshot["kind"] == "agent" {
            "agent.create.update"
        } else {
            "workspace.create.update"
        },
        snapshot.clone(),
    )
}
fn response(kind: &str, id: &Value, snapshot: Option<&Value>, error: Option<&str>) -> Value {
    let mut data = json!({"requestId":id,"error":error});
    let name = if kind == "workspace" {
        data["workspace"] = Value::Null;
        data["setupTerminalId"] = Value::Null;
        "workspace.create.response"
    } else {
        data["agent"] = Value::Null;
        "agent.create.response"
    };
    if let Some(snapshot) = snapshot {
        for key in [
            "workspace",
            "agent",
            "setupSkippedReason",
            "errorCode",
            "error",
        ] {
            if let Some(value) = snapshot.get(key) {
                data[key] = value.clone();
            }
        }
        data["creation"] = snapshot.clone();
    }
    session_frame(name, data)
}

struct Reply {
    frame: Value,
    // Completion owns the slot until the physical socket has consumed the reply.
    _slot: Option<OwnedSemaphorePermit>,
}

pub(super) struct Requests {
    permits: Arc<Semaphore>,
    sender: mpsc::Sender<Reply>,
    receiver: mpsc::Receiver<Reply>,
}

impl Requests {
    pub fn new() -> Self {
        // Each of four requests can produce five updates and one final reply.
        let (sender, receiver) = mpsc::channel(24);
        Self {
            permits: Arc::new(Semaphore::new(4)),
            sender,
            receiver,
        }
    }

    pub async fn next(&mut self) -> Value {
        self.receiver
            .recv()
            .await
            .expect("socket owns sender")
            .frame
    }

    pub fn start(
        &self,
        h: &Arc<Host>,
        actor: &access::Principal,
        request: &Value,
    ) -> Option<Value> {
        let kind = if request["type"] == WORKSPACE {
            "workspace"
        } else {
            "agent"
        };
        let id = &request["requestId"];
        let reject = |error| Some(response(kind, id, None, Some(error)));
        if atom(id).is_none() {
            return Some(protocol_error(&Value::Null, "Invalid creation request ID"));
        }
        if atom(&request["idempotencyKey"]).is_none()
            || request.get("subscribe").is_some_and(|b| !b.is_boolean())
        {
            return reject("Invalid creation request");
        }
        let Ok(slot) = self.permits.clone().try_acquire_owned() else {
            return reject("Too many concurrent creation requests");
        };
        let Ok(permit) = h.creation_slots.clone().try_acquire_owned() else {
            return reject("The host is busy creating resources");
        };
        let worker = run::Worker {
            host: h.clone(),
            actor: actor.clone(),
            sender: self.sender.clone(),
            observing: request["subscribe"] == true,
            kind,
        };
        let request = request.clone();
        tokio::spawn(async move {
            let _permit = permit;
            worker.execute(request, slot).await;
        });
        None
    }
}
