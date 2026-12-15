//! Socket-local catalog cursors and durable workspace annotations.
use super::*;
use crate::dispatch::string;

pub(super) fn handles(kind: &str) -> bool {
    matches!(
        kind,
        "workspace.label.list.request"
            | "workspace.label.assignment.set.request"
            | "workspace.label.update.request"
            | "workspace.label.delete.inspect.request"
            | "workspace.label.delete.request"
    )
}

impl subscriptions::Subscriptions {
    pub(super) async fn label_request(&mut self, h: &Host, m: &Value) -> Value {
        let kind = m["type"].as_str().unwrap_or_default();
        match self.apply_labels(h, m).await {
            Ok(mut result) => {
                result["requestId"] = m["requestId"].clone();
                session_frame(&kind.replace(".request", ".response"), result)
            }
            Err(error) => {
                let full = error.to_string();
                let (code, message) = full
                    .split_once(": ")
                    .filter(|(code, _)| {
                        matches!(
                            *code,
                            "label_name_empty"
                                | "label_not_found"
                                | "label_name_taken"
                                | "workspace_not_found"
                        )
                    })
                    .unwrap_or(("workspace_label_failed", &full));
                session_frame(
                    "rpc_error",
                    json!({"requestId":m["requestId"],"requestType":kind,
                    "code":code,"error":message}),
                )
            }
        }
    }

    async fn apply_labels(&mut self, h: &Host, m: &Value) -> Result<Value> {
        ensure!(
            serde_json::to_vec(m)?.len() <= 32 * 1024,
            "label request too large"
        );
        let owner = if let Some(sub) = m.get("subscribe") {
            ensure!(
                m["type"] == "workspace.label.list.request" && sub.is_object(),
                "invalid subscription"
            );
            ensure!(!self.full(), "subscription limit reached");
            Some(if self.owned {
                let owner = if sub.get("subscriptionId").is_some() {
                    string(sub, "subscriptionId")?
                } else {
                    pilsner_domain::id("sub")
                };
                ensure!(
                    owner.len() <= 256 && !self.labels.contains_key(&owner),
                    "invalid or duplicate label subscription"
                );
                owner
            } else {
                String::new()
            })
        } else {
            None
        };
        let request = m.clone();
        let generation = h.label_generation.clone();
        let events = h.events.clone();
        let mut result =
            h.db.call(move |db| {
                let (result, change, ids) = db.workspace_labels(&request, &generation)?;
                // Publish in SQLite commit order. Scope subscriptions by the
                // snapshot head so a buffered pre-snapshot event isn't replayed.
                if let Some(change) = change {
                    let _ = events.send(json!({"workspaceLabelChange":change}));
                }
                for batch in ids.chunks(64) {
                    let _ = events.send(json!({"workspaceLabelMembers":batch}));
                }
                Ok(result)
            })
            .await?;
        if let Some(id) = owner {
            let head = result["sync"]["headSeq"]
                .as_i64()
                .context("missing label cursor")?;
            if self.owned {
                result["subscriptionId"] = json!(id);
            }
            self.labels.insert(id, head);
        }
        Ok(result)
    }

    pub(super) async fn label_change(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        change: &Value,
    ) -> Result<()> {
        let seq = change["seq"].as_i64().context("missing label sequence")?;
        for (sub, last) in &mut self.labels {
            if seq <= *last {
                continue;
            }
            principal.check(
                h.policy.as_ref(),
                "workspace.label.list.request",
                &Value::Null,
            )?;
            ensure!(seq == *last + 1, "label subscription fell behind");
            subscriptions::deliver(
                ws,
                session_frame("workspace.label.update", change.clone()),
                sub,
            )
            .await?;
            *last = seq;
        }
        Ok(())
    }
}

pub(super) async fn annotate(h: &Host, m: &Value) -> Value {
    let method = m["type"].as_str().unwrap_or_default();
    let (binding, field) = match method {
        "workspace.title.set.request" => ("workspaceId", "title"),
        "workspace.pin.set.request" => ("workspaceId", "pinnedAt"),
        "agent.metadata.update.request" => ("agentId", "metadata"),
        _ => ("workspaceId", "metadata"),
    };
    let request = m.clone();
    let result =
        h.db.call(move |db| {
            let id = string(&request, binding)?;
            if binding == "agentId" {
                db.patch_agent_metadata(&id, &request["patch"])
            } else {
                db.annotate_workspace(&id, &string(&request, "type")?, &request)
            }
        })
        .await;
    let mut reply =
        json!({(binding):m[binding],(field):null,"accepted":result.is_ok(),"error":null});
    match result {
        Ok(value) => {
            reply[field] = value;
            let _ = h.events.send(if binding == "agentId" {
                json!({"agentId":m[binding],"kind":"agent_configured"})
            } else {
                json!({"workspaceChanged":m[binding]})
            });
        }
        Err(e) => reply["error"] = json!(e.to_string()),
    }
    reply
}
