//! Collection subscriptions belong to one authenticated physical socket.
use super::*;
use crate::dispatch::string;
use pilsner_storage::{Pending, update_json_digest};
use sha2::{Digest, Sha256};

const LIMIT: usize = 32;
struct View {
    agent: String,
    revision: i64,
    signatures: HashMap<String, [u8; 32]>,
}
#[derive(Default)]
pub(super) struct Queues(HashMap<String, View>);

fn item(row: &Pending, position: usize) -> Value {
    let mut result = json!({"id":row.id,"seq":position,"enqueuedAt":row.enqueued_at,"text":row.prompt,
        "sender":{"kind":"user"},"held":row.held,
        "state":if row.dispatching{"dispatching"}else{"queued"}});
    if !row.attachments.is_empty() {
        result["attachments"] = json!(row.attachments);
    }
    if let Some(sender) = &row.sender {
        result["sender"] = sender.clone();
    }
    if let Some(target) = &row.provider_switch {
        result["providerSwitch"] = target.clone();
    }
    result
}

async fn read(h: &Host, agent: &str) -> Result<(i64, Vec<Pending>)> {
    let id = agent.to_owned();
    h.db.call(move |db| Ok((db.queue_revision(&id)?, db.client_queue(&id)?)))
        .await
}
fn epoch(h: &Host, id: &str) -> String {
    format!("queue-{}-{id}", h.server_id)
}

impl View {
    fn project(&mut self, revision: i64, rows: &[Pending]) -> Value {
        let mut upserts = vec![];
        let mut next = HashMap::new();
        for (index, row) in rows.iter().enumerate() {
            let mut digest = Sha256::new();
            digest.update([index as u8, row.held as u8, row.dispatching as u8]);
            digest.update(row.prompt.as_bytes());
            if let Some(target) = &row.provider_switch {
                digest.update([2]);
                update_json_digest(&mut digest, target)
                    .expect("JSON switch target serializes to digest");
            }
            if let Some(sender) = &row.sender {
                digest.update([1]);
                update_json_digest(&mut digest, sender).expect("JSON sender serializes to digest");
            }
            if !row.attachments.is_empty() {
                digest.update([0]);
                update_json_digest(&mut digest, &row.attachments)
                    .expect("JSON values serialize to digest");
            }
            let digest: [u8; 32] = digest.finalize().into();
            if self.signatures.get(&row.id) != Some(&digest) {
                upserts.push(json!({"seq":revision,"value":item(row,index+1)}));
            }
            next.insert(row.id.clone(), digest);
        }
        let removals = self
            .signatures
            .keys()
            .filter(|id| !next.contains_key(*id))
            .map(|id| json!({"id":id,"seq":revision}))
            .collect::<Vec<_>>();
        self.signatures = next;
        self.revision = revision;
        json!({"upserts":upserts,"removals":removals,"meta":{"held":rows.iter().any(|p|p.held)}})
    }
}

impl Queues {
    pub async fn updates(&mut self, h: &Host, id: &str, ws: &mut WebSocket) -> Result<()> {
        let (head, rows) = read(h, id).await?;
        for (sub, view) in &mut self.0 {
            if view.agent != id || head == view.revision {
                continue;
            }
            let prev = view.revision;
            let event = view.project(head, &rows);
            send(ws,session_frame("agent.queue.update",json!({"subscriptionId":sub,"epoch":epoch(h,id),"prevSeq":prev,"seq":head,"event":event}))).await?;
        }
        Ok(())
    }
    pub async fn request(
        &mut self,
        h: &Arc<Host>,
        principal: &access::Principal,
        m: &Value,
    ) -> Value {
        let method = m["type"].as_str().unwrap_or_default();
        let kind = method.replace(".request", ".response");
        let mut reply = json!({"requestId":m["requestId"],"error":null});
        if method == "agent.queue.sync.request" {
            match self.sync(h, m).await {
                Ok(payload) => reply = payload,
                Err(e) => reply["error"] = json!(e.to_string()),
            }
        } else {
            let promote = method == "agent.queue.promote.request";
            let action = if promote {
                "queue.promote"
            } else {
                "queue.remove"
            };
            let mut args = json!({"id":m["agentId"],"messageId":m["messageId"]});
            reply["agentId"] = m["agentId"].clone();
            reply["messageId"] = m["messageId"].clone();
            let flag = if promote { "promoted" } else { "withdrawn" };
            reply[flag] = json!(false);
            if promote
                && !matches!(
                    m["activeTurnBehavior"].as_str(),
                    Some("steer" | "interrupt")
                )
            {
                reply["error"] = json!("invalid promotion behavior");
                return session_frame(&kind, reply);
            }
            if promote {
                args["activeTurnBehavior"] = m["activeTurnBehavior"].clone();
            }
            args["clientQueueId"] = m["messageId"].clone();
            match h
                .prompt_action(principal.clone(), action, &args, String::new())
                .await
            {
                Ok(result) => {
                    reply[flag] = result["ok"].clone();
                    reply["reason"] = result["reason"].clone();
                    if !promote {
                        reply["item"] = serde_json::from_value::<Pending>(result["item"].clone())
                            .map(|mut row| {
                                row.id = m["messageId"].as_str().unwrap_or_default().to_owned();
                                item(&row, result["position"].as_u64().unwrap_or(1) as usize)
                            })
                            .unwrap_or(Value::Null);
                    }
                }
                Err(e) => reply["error"] = json!(e.to_string()),
            }
        }
        session_frame(&kind, reply)
    }
    pub fn release(&mut self, id: &str) {
        self.0.remove(id);
    }
    pub fn watches(&self, id: &str) -> bool {
        self.0.values().any(|v| v.agent == id)
    }
    pub fn forget_agent(&mut self, id: &str) {
        self.0.retain(|_, entry| entry.agent != id);
    }
    async fn sync(&mut self, h: &Host, m: &Value) -> Result<Value> {
        let id = string(&m["args"], "agentId")?;
        let subscribe = m
            .get("subscribe")
            .map(|s| -> Result<String> {
                ensure!(s.is_object(), "invalid subscription");
                let sub = if s.get("subscriptionId").is_some() {
                    string(s, "subscriptionId")?
                } else {
                    pilsner_domain::id("sub")
                };
                ensure!(sub.len() <= 256, "invalid subscription id");
                if let Some(v) = self.0.get(&sub) {
                    ensure!(v.agent == id, "subscription already in use");
                } else {
                    ensure!(self.0.len() < LIMIT, "queue subscription limit reached");
                }
                Ok(sub)
            })
            .transpose()?;
        let (head, rows) = read(h, &id).await?;
        let epoch = epoch(h, &id);
        let mut view = View {
            agent: id,
            revision: head,
            signatures: Default::default(),
        };
        let mut delta = view.project(head, &rows);
        let mut response = json!({"requestId":m["requestId"],"error":null});
        let reason = if let Some(cursor) = m.get("sync") {
            let previous = cursor["epoch"].as_str().context("invalid queue epoch")?;
            let after = cursor["afterSeq"]
                .as_u64()
                .context("invalid queue cursor")?;
            if previous != epoch {
                Some("epoch_changed")
            } else if after != head as u64 {
                Some("cursor_expired")
            } else {
                None
            }
        } else {
            Some("no_cursor")
        };
        if let Some(reason) = reason {
            response["sync"] =
                json!({"mode":"snapshot","epoch":epoch,"headSeq":head,"reason":reason});
            response["snapshot"] = json!({"items":delta["upserts"].take(),"meta":delta["meta"]});
        } else {
            response["sync"] = json!({"mode":"changes","epoch":epoch,"headSeq":head});
            response["delta"] = json!({"upserts":[],"removals":[]});
        }
        if let Some(sub) = subscribe {
            response["subscriptionId"] = json!(sub);
            self.0.insert(sub, view);
        }
        Ok(response)
    }
}
