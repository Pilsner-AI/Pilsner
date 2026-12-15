//! Physical socket ownership. Legacy clients replace one aggregate timeline.
use super::*;
use pilsner_storage::TimelineHead;

#[derive(Default)]
pub(super) struct Subscriptions {
    pub owned: bool,
    pub rewind: bool,
    pub provider_switches: bool,
    pub labels: HashMap<String, i64>,
    pub(super) provider_updates: HashMap<String, String>,
    pub timelines: HashMap<String, HashMap<String, TimelineHead>>,
    pub directories: directory_live::Directories,
    pub events: HashMap<String, HashSet<String>>,
}
impl Subscriptions {
    pub async fn project_changed(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        registered: bool,
    ) -> Result<()> {
        if self.listeners("project.update").next().is_some() {
            principal.check(h.policy.as_ref(), "project.list.request", &Value::Null)?;
            let key = id.to_owned();
            let scope = directory_sync::Scope::Projects;
            let mut index = scope.lock(h).await;
            let item = project(&h.db.call(move |db| db.project(&key)).await?);
            let seq = index
                .replace(id, Some(&item))
                .context("project version limit")?;
            drop(index);
            for sub in self.listeners("project.update") {
                deliver(
                    ws,
                    session_frame(
                        "project.update",
                        json!({"kind":"upsert","project":item,"generation":scope.generation(h),"seq":seq}),
                    ),
                    sub,
                )
                .await?;
            }
        }
        if registered || self.directories.len() == 0 {
            return Ok(());
        }
        let mut after = String::new();
        loop {
            let key = id.to_owned();
            let workspaces =
                h.db.call(move |db| db.project_workspace_ids(&key, &after))
                    .await?;
            let Some(last) = workspaces.last() else { break };
            after = last.clone();
            for workspace in workspaces {
                self.directories
                    .workspace(h, principal, ws, &workspace)
                    .await?;
                self.directories
                    .workspace_members(h, principal, ws, &workspace, self.owned)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn subscribe_timelines(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        request: &Value,
    ) -> Result<Value> {
        let requested = request["agentIds"]
            .as_array()
            .context("expected agent IDs")?;
        ensure!(requested.len() <= 1024, "too many timeline subscriptions");
        let mut ids = requested
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 512)
                    .map(str::to_owned)
                    .context("invalid timeline agent ID")
            })
            .collect::<Result<Vec<_>>>()?;
        ids.sort_unstable();
        ids.dedup();
        let cursors = request
            .get("cursors")
            .map(|v| v.as_object().context("invalid timeline cursors"))
            .transpose()?;
        let mut expected = HashMap::new();
        for id in &ids {
            principal.check(
                h.policy.as_ref(),
                "fetch_agent_timeline_request",
                &json!({"agentId":id}),
            )?;
            if let Some(cursor) = cursors.and_then(|c| c.get(id)) {
                let epoch = cursor["epoch"]
                    .as_str()
                    .filter(|e| e.len() <= 1024)
                    .context("invalid cursor epoch")?;
                let seq = cursor["seq"]
                    .as_i64()
                    .filter(|s| *s >= 0)
                    .context("invalid cursor sequence")?;
                expected.insert(id.clone(), (epoch.to_owned(), seq));
            }
        }
        let mut response = json!({"agentIds":ids,"requestId":request["requestId"]});
        let mut freshness = json!({});
        let mut snapshots = serde_json::Map::new();
        for id in expected.keys() {
            freshness[id] = json!("behind");
        }
        if !expected.is_empty() {
            let loaded = h.workers.lock().await;
            expected.retain(|id, _| loaded.contains_key(id));
        }
        // The socket subscribes to the host broadcast before reading a request.
        // Rows committed after this SQLite read remain buffered for this owner.
        let (heads, candidates) =
            h.db.call(move |db| {
                let mut heads = HashMap::new();
                let mut candidates = Vec::new();
                for id in ids {
                    let Some(head) = db.timeline_head(&id)? else {
                        continue;
                    };
                    if expected
                        .get(&id)
                        .is_some_and(|(epoch, seq)| *epoch == head.epoch && *seq == head.seq)
                    {
                        let agent = db.agent(&id)?;
                        candidates.push((
                            id.clone(),
                            snapshot(&agent, &db.workspace(&agent.workspace_id)?),
                        ));
                    }
                    heads.insert(id, head);
                }
                Ok((heads, candidates))
            })
            .await?;
        if cursors.is_some() {
            for (id, mut agent) in candidates {
                principal.check(
                    h.policy.as_ref(),
                    "fetch_agent_request",
                    &json!({"agentId":id}),
                )?;
                h.decorate(&mut agent).await;
                snapshots.insert(id, agent);
            }
            // Decorating permission state can yield. A concurrent commit must
            // not certify a cursor that was current only before that await.
            if !snapshots.is_empty() {
                let checks: Vec<_> = snapshots
                    .keys()
                    .map(|id| {
                        let head = &heads[id];
                        (id.clone(), head.epoch.clone(), head.seq)
                    })
                    .collect();
                let changed =
                    h.db.call(move |db| {
                        let mut changed = Vec::new();
                        for (id, epoch, seq) in checks {
                            if db
                                .timeline_head(&id)?
                                .is_none_or(|head| head.epoch != epoch || head.seq != seq)
                            {
                                changed.push(id);
                            }
                        }
                        Ok(changed)
                    })
                    .await?;
                for id in changed {
                    snapshots.remove(&id);
                }
                for id in snapshots.keys() {
                    freshness[id] = json!("current");
                }
            }
            response["timelines"] = freshness;
            response["agents"] = Value::Object(snapshots);
        }
        let key = if self.owned {
            let key = pilsner_domain::id("sub");
            response["subscriptionId"] = json!(key);
            key
        } else {
            String::new()
        };
        self.timelines.insert(key, heads);
        Ok(session_frame(
            "agent.timeline.set_subscription.response",
            response,
        ))
    }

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
                        | "agent_detached"
                        | "agent_closed"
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
                if let Some(head) = agents.get_mut(id)
                    && seq >= head.segment
                {
                    head.provider = next.to_owned();
                    head.segment = seq;
                }
            }
        }
        let selected = || {
            self.timelines
                .iter()
                .filter_map(|(sub, agents)| agents.get(id).map(|p| (sub, p)))
        };
        if let Some(event) = ev.get("permission") {
            let provider = selected().next().map(|(_, head)| head.provider.clone());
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
        for (sub, head) in selected() {
            let (provider, epoch) = (&head.provider, &head.epoch);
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
                } else if seq < head.segment {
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
        self.labels.remove(id);
        self.provider_updates.remove(id);
        self.timelines.remove(id);
        self.directories.release(id);
        self.events.remove(id);
    }

    pub fn full(&self) -> bool {
        self.timelines.len()
            + self.directories.len()
            + self.events.len()
            + self.labels.len()
            + self.provider_updates.len()
            >= 64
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
            "provider.installation.update.subscribe.request" if payload["error"].is_null() => {
                if self.owned {
                    let provider = payload["provider"].as_str().context("missing provider")?;
                    let id = pilsner_domain::id("sub");
                    self.provider_updates.insert(id.clone(), provider.into());
                    payload["subscriptionId"] = json!(id);
                }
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
