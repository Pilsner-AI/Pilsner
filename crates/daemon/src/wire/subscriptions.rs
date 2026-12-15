//! Physical socket ownership. Legacy clients replace one aggregate timeline.
use super::*;

#[derive(Default)]
pub(super) struct Subscriptions {
    pub owned: bool,
    pub rewind: bool,
    pub provider_switches: bool,
    pub timelines: HashMap<String, HashMap<String, (String, String, i64)>>,
    pub directories: directory_live::Directories,
    pub events: HashMap<String, HashSet<String>>,
}
impl Subscriptions {
    pub async fn agent(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        ev: &Value,
    ) -> Result<()> {
        let changed = ev.get("permission").is_some()
            || matches!(
                ev["kind"].as_str(),
                Some(
                    "completed"
                        | "failed"
                        | "cancelled"
                        | "user_message"
                        | "usage_updated"
                        | "rewind"
                        | "provider_switch"
                        | "agent_created"
                        | "agent_configured"
                        | "agent_archived"
                )
            );
        if changed {
            self.directories
                .agent(h, principal, ws, id, self.owned)
                .await?;
        }
        let seq = ev["seq"].as_i64();
        let next = timeline::switched_to(ev["kind"].as_str().unwrap_or_default(), &ev["data"]);
        if let (Some(next), Some(seq)) = (next, seq) {
            for agents in self.timelines.values_mut() {
                if let Some((provider, _, segment)) = agents.get_mut(id)
                    && seq >= *segment
                {
                    *provider = next.to_owned();
                    *segment = seq;
                }
            }
        }
        let selected = || {
            self.timelines
                .iter()
                .filter_map(|(sub, agents)| agents.get(id).map(|p| (sub, p)))
        };
        if let Some(event) = ev.get("permission") {
            let provider = selected()
                .next()
                .map(|(_, (provider, _, _))| provider.clone());
            if !self.owned && provider.is_none() {
                return Ok(());
            }
            if self.owned
                && !self.events.values().any(|v| {
                    v.contains("agent_permission_request")
                        || v.contains("agent_permission_resolved")
                })
            {
                return Ok(());
            }
            principal.check(h.policy.as_ref(), "permission.list", &json!({"id":id}))?;
            let provider = match provider {
                Some(p) => p,
                None => {
                    let key = id.to_owned();
                    h.db.call(move |db| Ok(db.agent(&key)?.provider)).await?
                }
            };
            let frame = permissions::frame(id, &provider, event)?;
            if !self.owned {
                return send(ws, frame).await;
            }
            let kind = frame["message"]["type"]
                .as_str()
                .context("invalid permission event")?;
            for sub in self.listeners(kind) {
                deliver(ws, frame.clone(), sub).await?;
            }
            return Ok(());
        }
        if selected().next().is_some() {
            principal.check(
                h.policy.as_ref(),
                "fetch_agent_timeline_request",
                &json!({"agentId":id}),
            )?;
        }
        let mut older_provider = None;
        for (sub, (provider, epoch, segment)) in selected() {
            if ev["kind"] == "rewind" {
                let mut data = json!({"agentId":id,"epoch":epoch});
                let kind = if self.rewind {
                    data["seq"] = ev["seq"].clone();
                    data["retireFromSeq"] = ev["data"]["retireFromSeq"].clone();
                    "agent.timeline.rewind"
                } else {
                    "agent.timeline.replacement"
                };
                deliver(ws, session_frame(kind, data), sub).await?;
                continue;
            }
            if let Some(seq) = seq {
                if ev["kind"] == "provider_switch" && !self.provider_switches {
                    continue;
                }
                let provider = if let Some(next) = next {
                    next
                } else if seq < *segment {
                    // The subscription may have bound after this queued event was committed.
                    if older_provider.is_none() {
                        let id = id.to_owned();
                        let provider = provider.clone();
                        older_provider = Some(
                            h.db.call(move |db| db.provider_at(&id, seq, &provider))
                                .await?,
                        );
                    }
                    older_provider.as_deref().unwrap_or(provider)
                } else {
                    provider
                };
                if let Some(frame) =
                    timeline::as_frame(ev, provider, epoch, self.provider_switches)?
                {
                    deliver(ws, frame, sub).await?;
                }
            }
        }
        let viewed = selected().next().is_some();
        if !self.owned && viewed && changed && !self.directories.watches(true) {
            principal.check(
                h.policy.as_ref(),
                "fetch_agent_request",
                &json!({"agentId":id}),
            )?;
            let agent = timeline::snapshot_for(h, id.to_owned()).await?;
            let frame = session_frame(
                "agent_update",
                if ev["kind"] == "agent_archived" {
                    json!({"kind":"remove","agentId":id})
                } else {
                    json!({"kind":"upsert","agent":agent})
                },
            );
            send(ws, frame).await?;
        }
        Ok(())
    }

    pub fn release(&mut self, id: &str) {
        self.timelines.remove(id);
        self.directories.release(id);
        self.events.remove(id);
    }

    pub fn full(&self) -> bool {
        self.timelines.len() + self.directories.len() + self.events.len() >= 64
    }

    pub fn register(&mut self, m: &Value, reply: &mut Value) -> Result<()> {
        let kind = m["type"].as_str().unwrap_or("");
        let payload = &mut reply["message"]["payload"];
        match kind {
            "session.events.set_subscription.request" => {
                if !self.owned {
                    self.events.clear();
                }
                if let Some(id) = payload["subscriptionId"].as_str() {
                    let events = m["events"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .take(64)
                        .collect();
                    self.events.insert(id.to_owned(), events);
                }
            }
            "fetch_agents_request" | "fetch_workspaces_request" => {
                self.directories.register(m, reply, self.owned)?;
            }
            "workspace.setup.subscribe.request" => {
                payload["subscriptionId"] = json!(pilsner_domain::id("sub"))
            }
            _ => (),
        }
        Ok(())
    }

    pub fn listeners<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a str> {
        self.events
            .iter()
            .filter(move |(_, events)| events.contains(kind))
            .map(|(id, _)| id.as_str())
    }
}

pub(super) async fn deliver(ws: &mut WebSocket, mut frame: Value, id: &str) -> Result<()> {
    if !id.is_empty() {
        frame["message"]["payload"]["subscriptionId"] = json!(id);
    }
    send(ws, frame).await
}
