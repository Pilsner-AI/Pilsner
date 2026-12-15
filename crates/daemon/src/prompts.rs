//! One durable queue owns all dispatches, including active-turn controls.
use super::*;
use crate::{access::Principal, dispatch::string, execution::Worker};
use pilsner_runtime::SendBehavior;
use pilsner_storage::SteerResult;
use std::sync::atomic::Ordering;

impl Host {
    pub(super) fn queue_changed(&self, agent: &str) {
        let _ = self.events.send(json!({"queueChanged":agent}));
    }

    pub(super) async fn prompt_action(
        self: &Arc<Self>,
        principal: Principal,
        action: &str,
        args: &Value,
        key: String,
    ) -> Result<Value> {
        let id = string(args, "id")?;
        let behavior = if args["activeTurnBehavior"].is_null() {
            SendBehavior::Queue
        } else {
            serde_json::from_value(args["activeTurnBehavior"].clone())?
        };
        let worker = self.workers.lock().await.get(&id).cloned();
        let _guard = if let Some(w) = &worker {
            Some(w.dispatch.lock().await)
        } else {
            None
        };
        let grants = self.grants.clone();
        let agent = id.clone();
        let actor = principal.clone();
        let payload = args.clone();
        let method = action.to_owned();
        let policy = self.policy.clone();
        let launch = worker.as_ref().map(|w| w.launch.clone());
        let (record, mut receipt) = self
            .db
            .call(move |db| {
                let id = agent;
                db.queue_revision(&id)?;
                let record = db.agent(&id)?;
                let running = record.status == "running";
                if running
                    && behavior != SendBehavior::Queue
                    && let Some(launch) = &launch
                {
                    actor.check(policy.as_ref(), "agent.turn", launch)?;
                    if behavior == SendBehavior::Interrupt {
                        actor.check(policy.as_ref(), "agent.stop", &json!({"id":id}))?;
                    }
                }
                let mut result = json!({"ok":true});
                let message = if method == "agent.send" {
                    let prompt = string(&payload, "prompt")?;
                    let (message, new) = db.enqueue_with_message(
                        &id,
                        &key,
                        &prompt,
                        payload["clientMessageId"].as_str(),
                    )?;
                    result["accepted"] = json!(true);
                    result["messageId"] = json!(message);
                    if !new {
                        if db.pending(&id)?.iter().any(|p| p.id == message) {
                            result["deliveryStatus"] = json!("queued");
                        }
                        return Ok((None, result));
                    }
                    if running && behavior == SendBehavior::Interrupt {
                        db.update_pending(&id, &message, "promote", None)?;
                    }
                    message
                } else {
                    let msg = if let Some(client) = payload["clientQueueId"].as_str() {
                        let Some(internal) = db.resolve_queue_id(&id, client)? else {
                            return Ok((None, json!({"ok":false,"reason":"not_found"})));
                        };
                        internal
                    } else {
                        string(&payload, "messageId")?
                    };
                    let rows = db.pending(&id)?;
                    let Some((index, item)) = rows
                        .iter()
                        .enumerate()
                        .find(|(_, p)| p.id == msg && !p.dispatching)
                    else {
                        let reason = if db.dispatching(&id, &msg)? {
                            "already_dispatching"
                        } else {
                            "not_found"
                        };
                        return Ok((None, json!({"ok":false,"reason":reason})));
                    };
                    let change = method
                        .strip_prefix("queue.")
                        .context("unknown queue method")?;
                    db.update_pending(&id, &msg, change, payload["prompt"].as_str())?;
                    if change == "remove" {
                        grants.take(&id, &msg);
                        return Ok((
                            Some(record),
                            json!({"ok":true,"item":item,"position":index+1}),
                        ));
                    }
                    msg
                };
                result["messageId"] = json!(message);
                grants.assign(&id, &message, actor);
                Ok((Some(record), result))
            })
            .await?;
        let Some(record) = record else {
            return Ok(receipt);
        };
        self.queue_changed(&id);
        if matches!(action, "queue.remove" | "queue.edit") {
            return Ok(receipt);
        }
        if record.status == "running" {
            let msg = string(&receipt, "messageId")?;
            let applied = if let Some(w) = &worker {
                self.active_control(w, &id, &msg, behavior).await?
            } else {
                false
            };
            if !applied {
                receipt["deliveryStatus"] = json!("queued");
                receipt["activeTurnBehavior"] = json!("queue");
            }
        }
        self.kick(record).await?;
        Ok(receipt)
    }

    async fn active_control(
        &self,
        w: &Worker,
        id: &str,
        msg: &str,
        behavior: SendBehavior,
    ) -> Result<bool> {
        if behavior == SendBehavior::Queue {
            return Ok(false);
        }
        if behavior == SendBehavior::Interrupt {
            if w.runtime.stop().await? {
                w.replacing.store(true, Ordering::SeqCst);
                return Ok(true);
            }
            return Ok(false);
        }
        let (a, m) = (id.to_owned(), msg.to_owned());
        let prompt = self.db.call(move |db| db.begin_steer(&a, &m)).await?;
        self.queue_changed(id);
        let outcome = match w.runtime.steer_active(prompt).await {
            Ok(true) => SteerResult::Delivered,
            Ok(false) => SteerResult::Rejected,
            Err(_) => SteerResult::Unknown,
        };
        let (a, m) = (id.to_owned(), msg.to_owned());
        let row = self
            .db
            .call(move |db| db.finish_steer(&a, &m, outcome))
            .await?;
        if outcome != SteerResult::Rejected {
            self.grants.take(id, msg);
        }
        self.queue_changed(id);
        if let Some(event) = row {
            let _ = self.events.send(json!(event));
        }
        ensure!(
            outcome != SteerResult::Unknown,
            "steering outcome unknown; message held for review"
        );
        Ok(outcome == SteerResult::Delivered)
    }
}
