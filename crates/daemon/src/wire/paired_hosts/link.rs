//! Bounded, read-only compatibility channels under a local owner's socket.
use super::{routes, *};
use pilsner_host_links::Operation;
use tokio::{
    sync::{Semaphore, mpsc, watch},
    task::JoinHandle,
    time::timeout,
};

pub(super) const OPEN: &str = "hosts.link.open.request";
pub(super) const ACK: &str = "hosts.link.ack.request";
const BAD_FRAME: Problem = Problem("invalid_request", "Invalid host link frame.");
const REVOKED: Problem = Problem("permission_denied", "Host link access was revoked.");
const LIMITED: Problem = Problem(
    "resource_limit",
    "Host link buffer or channel limit reached.",
);
const CLOSED: Problem = Problem("host_offline", "The host link closed.");
const MAX_FRAME: usize = 32 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;
const ACK_TIMEOUT: Duration = Duration::from_secs(5);
static SLOTS: Semaphore = Semaphore::const_new(32);

#[derive(Default)]
pub(super) struct Links(BTreeMap<String, Channel>);

struct Channel {
    scope: String,
    input: mpsc::Sender<String>,
    credit: Option<Credit>,
    worker: JoinHandle<()>,
}

struct Credit {
    sent: u64,
    acknowledged: watch::Sender<u64>,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

pub(super) enum Event {
    Data(String, Option<u64>),
    End(Problem),
}

fn permitted(h: &Host, actor: &Principal, local: bool) -> bool {
    authorized(h, actor, local) && actor.check(h.policy.as_ref(), OPEN, &Value::Null).is_ok()
}

impl Links {
    pub(super) fn contains(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    pub(super) fn release(&mut self, id: &str) {
        self.0.remove(id);
    }

    pub(super) fn release_scope(&mut self, scope: &str) {
        self.0.retain(|_, entry| entry.scope != scope);
    }

    pub(super) fn close(&mut self, id: &str, problem: Problem) -> Value {
        self.release(id);
        session_frame(
            "hosts.route.closed",
            json!({"subscriptionId":id,"code":problem.0,"message":problem.1}),
        )
    }

    pub(super) fn control(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        local: bool,
        m: &Value,
        len: usize,
        output: &mpsc::Sender<routes::Output>,
    ) -> Option<Value> {
        if m["type"] == ACK {
            let id = m["routeId"].as_str()?;
            let entry = self.0.get_mut(id)?;
            if !permitted(h, actor, local) {
                return Some(self.close(id, REVOKED));
            }
            if let Some(credit) = &entry.credit
                && m.as_object()?.len() == 3
                && m["sequence"].as_u64() == Some(credit.sent)
            {
                credit.acknowledged.send_if_modified(|acknowledged| {
                    if *acknowledged >= credit.sent {
                        return false;
                    }
                    *acknowledged = credit.sent;
                    true
                });
            }
            return None;
        }
        let request = &m["requestId"];
        let valid = |key: &str| matches!(key, "type" | "requestId" | "channelId" | "flowControl");
        Some(if !pairing::valid_id(request) {
            INVALID.frame(OPEN, &Value::Null)
        } else if !permitted(h, actor, local) {
            FORBIDDEN.frame(OPEN, request)
        } else if len > 4096
            || !m
                .as_object()
                .is_some_and(|fields| fields.keys().all(|key| valid(key)))
            || !pairing::valid_id(&m["channelId"])
            || m["channelId"].as_str().is_none_or(|id| id.len() > 256)
            || m.get("flowControl")
                .is_some_and(|value| !value.is_boolean())
        {
            INVALID.frame(OPEN, request)
        } else {
            let scope = m["channelId"].as_str().expect("validated channel ID");
            if self.0.values().any(|entry| entry.scope == scope) {
                return Some(INVALID.frame(OPEN, request));
            }
            if self.0.len() >= MAX_JOBS {
                return Some(LIMITED.frame(OPEN, request));
            }
            let Ok(permit) = SLOTS.try_acquire() else {
                return Some(LIMITED.frame(OPEN, request));
            };
            let id = pilsner_domain::id("sub");
            let (input, frames) = mpsc::channel(4);
            let (ack, acknowledged) = watch::channel(0);
            let flow = m["flowControl"] == true;
            let peer = Peer {
                id: id.clone(),
                host: h.clone(),
                actor: actor.clone(),
                output: output.clone(),
            };
            let worker = tokio::spawn(async move {
                let _permit = permit;
                if let Err(problem) = peer.serve(frames, flow.then_some(acknowledged)).await {
                    let _ = peer.emit(Event::End(problem)).await;
                }
            });
            self.0.insert(
                id.clone(),
                Channel {
                    scope: scope.into(),
                    input,
                    worker,
                    credit: flow.then_some(Credit {
                        sent: 0,
                        acknowledged: ack,
                    }),
                },
            );
            let mut reply = json!({"requestId":request,"routeId":id});
            if flow {
                reply["flowControl"] = json!(true);
            }
            session_frame("hosts.link.open.response", reply)
        })
    }

    pub(super) fn feed(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
        id: &str,
        m: &Value,
        len: usize,
    ) -> Option<Value> {
        if !permitted(h, actor, local) {
            return Some(self.close(id, REVOKED));
        }
        let channel = self.0.get(id)?;
        let input = m["data"].as_str().filter(|data| data.len() <= MAX_FRAME);
        let problem = if len <= MAX_FRAME * 6 + 1024
            && m["binary"] == false
            && m.as_object()?.len() == 4
            && let Some(input) = input
        {
            match channel.input.try_send(input.to_owned()) {
                Ok(()) => return None,
                Err(mpsc::error::TrySendError::Full(_)) => LIMITED,
                Err(mpsc::error::TrySendError::Closed(_)) => CLOSED,
            }
        } else {
            BAD_FRAME
        };
        Some(self.close(id, problem))
    }

    pub(super) fn deliver(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
        id: &str,
        event: Event,
    ) -> Option<Value> {
        let entry = self.0.get_mut(id)?;
        if !permitted(h, actor, local) {
            return Some(self.close(id, REVOKED));
        }
        match event {
            Event::End(problem) => Some(self.close(id, problem)),
            Event::Data(data, seq) => {
                if let Some(credit) = &mut entry.credit
                    && let Some(seq) = seq
                {
                    credit.sent = seq;
                }
                Some(session_frame(
                    "hosts.route.frame",
                    json!({"subscriptionId":id,"data":data,"binary":false}),
                ))
            }
        }
    }
}

struct Peer {
    id: String,
    host: Arc<Host>,
    actor: Principal,
    output: mpsc::Sender<routes::Output>,
}

impl Peer {
    fn check(&self) -> Outcome<()> {
        permitted(&self.host, &self.actor, true)
            .then_some(())
            .ok_or(REVOKED)
    }

    async fn emit(&self, event: Event) -> Outcome<()> {
        self.output
            .send((self.id.clone(), routes::Event::Link(event)))
            .await
            .map_err(|_| CLOSED)
    }

    async fn serve(
        &self,
        mut input: mpsc::Receiver<String>,
        mut credit: Option<watch::Receiver<u64>>,
    ) -> Outcome<()> {
        let mut hello = true;
        let until = Instant::now() + Duration::from_secs(15);
        let mut recheck = tokio::time::interval(Duration::from_secs(1));
        recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut sent: u64 = 0;
        loop {
            let data = tokio::select! {
                _ = tokio::time::sleep_until(until), if hello => return Err(BAD_FRAME),
                _ = recheck.tick() => { self.check()?; continue; }
                data = input.recv() => data.ok_or(CLOSED)?,
            };
            self.check()?;
            let payload: Value = serde_json::from_str(&data).map_err(|_| BAD_FRAME)?;
            let reply = if hello {
                hello = false;
                routes::server_info(&self.host.server_id, &payload, false)?
            } else {
                let Some(reply) = self.request(&payload).await? else {
                    continue;
                };
                reply
            };
            self.check()?;
            let data = reply.to_string();
            if data.len() > MAX_RESPONSE {
                return Err(LIMITED);
            }
            sent = sent.checked_add(1).ok_or(LIMITED)?;
            self.emit(Event::Data(data, credit.as_ref().map(|_| sent)))
                .await?;
            // Pinned clients acknowledge the implicit per-channel delivery ordinal.
            if let Some(ack) = &mut credit {
                let deadline = Instant::now() + ACK_TIMEOUT;
                while *ack.borrow_and_update() < sent {
                    tokio::select! {
                        _ = tokio::time::sleep_until(deadline) => return Err(LIMITED),
                        _ = recheck.tick() => self.check()?,
                        changed = ack.changed() => changed.map_err(|_| CLOSED)?,
                    }
                }
            }
        }
    }

    async fn request(&self, frame: &Value) -> Outcome<Option<Value>> {
        if frame["type"] == "ping" {
            return Ok(Some(json!({"type":"pong"})));
        }
        if frame["type"] != "session" {
            return Err(BAD_FRAME);
        }
        let request = &frame["message"];
        let method = request["type"]
            .as_str()
            .filter(|method| method.len() <= 128)
            .ok_or(BAD_FRAME)?;
        if method == "client_heartbeat" {
            return Ok(None);
        }
        let id = &request["requestId"];
        if !pairing::valid_id(id) {
            return Err(BAD_FRAME);
        }
        if Operation::directory_read(request.clone()).is_err() {
            return Ok(Some(UNSUPPORTED.frame(method, id)));
        }
        Ok(Some(
            match timeout(
                Duration::from_secs(3),
                super::super::paired_read::read_directory(&self.host, &self.actor, request),
            )
            .await
            {
                Ok(Ok(reply)) => reply,
                _ => REVOKED.frame(method, id),
            },
        ))
    }
}
