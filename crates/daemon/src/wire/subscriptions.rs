//! Physical socket ownership. Legacy clients replace one aggregate timeline.
use super::*;

#[derive(Default)]
pub(super) struct Subscriptions {
    pub owned: bool,
    pub rewind: bool,
    pub timelines: HashMap<String, HashMap<String, (String, String)>>,
    pub directories: HashMap<String, (String, bool)>,
    pub events: HashMap<String, HashSet<String>>,
}
impl Subscriptions {
    // A directory opened while this workspace was hidden has never seen its agents.
    // Page them directly to the owning socket instead of flooding the host event bus.
    pub async fn workspace_members(
        &self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
    ) -> Result<()> {
        if !self
            .directories
            .values()
            .any(|(kind, _)| kind == "fetch_agents_request")
        {
            return Ok(());
        }
        let mut cursor = String::new();
        loop {
            let key = id.to_owned();
            let (workspace, agents) = h
                .db
                .call(move |db| Ok((db.workspace(&key)?, db.workspace_agent_page(&key, &cursor)?)))
                .await?;
            let Some(last) = agents.last() else { break };
            cursor = last.id.clone();
            for agent in &agents {
                principal.check(
                    h.policy.as_ref(),
                    "fetch_agent_request",
                    &json!({"agentId":agent.id}),
                )?;
                let data = if workspace.archived {
                    json!({"kind":"remove","agentId":agent.id})
                } else {
                    let mut item = snapshot(agent, &workspace);
                    h.decorate(&mut item).await;
                    json!({"kind":"upsert","agent":item})
                };
                let frame = session_frame("agent_update", data);
                for (sub, (kind, background)) in &self.directories {
                    if kind == "fetch_agents_request" && (*background || !agent.background) {
                        deliver(ws, frame.clone(), if self.owned { sub } else { "" }).await?;
                        if !self.owned {
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn workspace(
        &self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
    ) -> Result<()> {
        if !self
            .directories
            .values()
            .any(|(k, _)| k == "fetch_workspaces_request")
        {
            return Ok(());
        }
        principal.check(
            h.policy.as_ref(),
            "fetch_workspace_request",
            &json!({"workspaceId":id}),
        )?;
        let key = id.to_owned();
        let (w, p, fields) =
            h.db.call(move |db| {
                let w = db.workspace(&key)?;
                let p = db.project(&w.project_id)?;
                let fields =
                    if matches!(w.kind.as_str(), "worktree" | "local_checkout" | "checkout") {
                        db.worktree_descriptors()?.remove(&key)
                    } else {
                        None
                    };
                Ok((w, p, fields))
            })
            .await?;
        let payload = if w.archived {
            json!({"kind":"remove","id":id})
        } else {
            json!({"kind":"upsert","workspace":managed::descriptor(&w,&p,fields.as_ref())})
        };
        for (sub, (kind, background)) in &self.directories {
            if kind == "fetch_workspaces_request" && (*background || !w.background) {
                deliver(ws, session_frame("workspace_update", payload.clone()), sub).await?;
            }
        }
        Ok(())
    }
    pub async fn agent(
        &self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        ev: &Value,
    ) -> Result<()> {
        let selected = || {
            self.timelines
                .iter()
                .filter_map(|(sub, agents)| agents.get(id).map(|p| (sub, p)))
        };
        if let Some(event) = ev.get("permission") {
            let provider = selected().next().map(|(_, (provider, _))| provider.clone());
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
        for (sub, (provider, epoch)) in selected() {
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
            if ev.get("seq").is_some()
                && let Some(frame) = timeline::as_frame(ev, provider, epoch)?
            {
                deliver(ws, frame, sub).await?;
            }
        }
        let viewed = selected().next().is_some();
        let directory = self
            .directories
            .values()
            .any(|(kind, _)| kind == "fetch_agents_request");
        if (directory || (!self.owned && viewed))
            && matches!(
                ev["kind"].as_str(),
                Some(
                    "completed"
                        | "failed"
                        | "cancelled"
                        | "user_message"
                        | "usage_updated"
                        | "rewind"
                        | "agent_created"
                        | "agent_configured"
                        | "agent_archived"
                )
            )
        {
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
            if !self.owned {
                send(ws, frame).await?;
            } else {
                for (sub, (kind, background)) in &self.directories {
                    if kind == "fetch_agents_request"
                        && (*background || agent["background"] != true)
                    {
                        deliver(ws, frame.clone(), sub).await?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn release(&mut self, id: &str) {
        self.timelines.remove(id);
        self.directories.remove(id);
        self.events.remove(id);
    }

    pub fn full(&self) -> bool {
        self.timelines.len() + self.directories.len() + self.events.len() >= 64
    }

    pub fn register(&mut self, m: &Value, reply: &mut Value) {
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
            "fetch_agents_request" | "fetch_workspaces_request" if m["subscribe"].is_object() => {
                let sub = pilsner_domain::id("sub");
                let background =
                    m["includeBackground"] == true || m["filter"]["includeBackground"] == true;
                payload["subscriptionId"] = json!(sub);
                self.directories.insert(sub, (kind.to_owned(), background));
            }
            "workspace.setup.subscribe.request" => {
                payload["subscriptionId"] = json!(pilsner_domain::id("sub"))
            }
            _ => (),
        }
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
