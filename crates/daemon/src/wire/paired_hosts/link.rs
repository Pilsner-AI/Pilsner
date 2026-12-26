//! Bounded, read-only compatibility channels under a local owner's socket.
use super::*;
use pilsner_host_links::Operation;
use tokio::time::timeout;

pub(super) const OPEN: &str = "hosts.link.open.request";
pub(super) const ACK: &str = "hosts.link.ack.request";
const BAD_FRAME: Problem = Problem("invalid_request", "Invalid host link frame.");
const REVOKED: Problem = Problem("permission_denied", "Host link access was revoked.");
const LIMITED: Problem = Problem("resource_limit", "Too many host links on this connection.");
const MAX_FRAME: usize = 32 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct Links(BTreeMap<String, Channel>);

struct Channel {
    scope: String,
    hello_deadline: Option<Instant>,
}

fn permitted(h: &Host, actor: &Principal, local: bool) -> bool {
    // The inner hello is never a source of authority.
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
            json!({
                "subscriptionId":id,"code":problem.0,"message":problem.1
            }),
        )
    }

    pub(super) fn control(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
        m: &Value,
        len: usize,
    ) -> Option<Value> {
        if m["type"] == ACK {
            // The open reply does not negotiate flow control; ACK has no effect.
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
            self.0.retain(|_, channel| {
                channel
                    .hello_deadline
                    .is_none_or(|deadline| deadline > Instant::now())
            });
            if self.0.len() >= MAX_JOBS {
                return Some(LIMITED.frame(OPEN, request));
            }
            let id = pilsner_domain::id("sub");
            self.0.insert(
                id.clone(),
                Channel {
                    scope: m["channelId"]
                        .as_str()
                        .expect("validated channel ID")
                        .into(),
                    hello_deadline: Some(Instant::now() + Duration::from_secs(15)),
                },
            );
            session_frame(
                "hosts.link.open.response",
                json!({"requestId":request,"routeId":id}),
            )
        })
    }

    pub(super) async fn feed(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        local: bool,
        id: &str,
        m: &Value,
        len: usize,
    ) -> Option<Value> {
        if !permitted(h, actor, local) {
            return Some(self.close(id, REVOKED));
        }
        let channel = self.0.get_mut(id)?;
        let data = m["data"].as_str().filter(|data| data.len() <= MAX_FRAME);
        let payload =
            if len <= MAX_FRAME * 6 + 1024 && m["binary"] == false && m.as_object()?.len() == 4 {
                data.and_then(|data| serde_json::from_str::<Value>(data).ok())
            } else {
                None
            };
        let Some(payload) = payload else {
            return Some(self.close(id, BAD_FRAME));
        };
        let reply = if let Some(deadline) = channel.hello_deadline.take() {
            if deadline <= Instant::now() {
                return Some(self.close(id, BAD_FRAME));
            }
            match super::routes::server_info(&h.server_id, &payload, false) {
                Ok(info) => info,
                Err(error) => return Some(self.close(id, error)),
            }
        } else if payload["type"] == "ping" {
            json!({"type":"pong"})
        } else if payload["type"] == "session" {
            let request = &payload["message"];
            let method = request["type"]
                .as_str()
                .filter(|type_| type_.len() <= 128)?;
            if method == "client_heartbeat" {
                return None;
            }
            let key = &request["requestId"];
            if !pairing::valid_id(key) {
                return Some(self.close(id, BAD_FRAME));
            }
            if Operation::directory_read(request.clone()).is_err() {
                UNSUPPORTED.frame(method, key)
            } else {
                match timeout(
                    Duration::from_secs(3),
                    super::super::paired_read::read_directory(h, actor, request),
                )
                .await
                {
                    Ok(Ok(reply)) => reply,
                    _ => REVOKED.frame(method, key),
                }
            }
        } else {
            return Some(self.close(id, BAD_FRAME));
        };
        if !permitted(h, actor, local) {
            return Some(self.close(id, REVOKED));
        }
        let data = reply.to_string();
        if data.len() > MAX_RESPONSE {
            return Some(self.close(id, LIMITED));
        }
        Some(session_frame(
            "hosts.route.frame",
            json!({"subscriptionId":id,"data":data,"binary":false}),
        ))
    }
}
