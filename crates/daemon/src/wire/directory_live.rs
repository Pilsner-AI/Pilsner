//! Request filters and membership are scoped to one physical socket.
use super::directory_sync::Scope;
use super::subscriptions::deliver;
use super::*;

#[derive(Default)]
pub(super) struct Directories(HashMap<String, Directory>);

struct Directory {
    agents: bool,
    supports_background_agents: bool,
    all_providers: bool,
    criteria: Value,
    scope: Option<Scope>,
    head: u64,
    // Agent to workspace; workspace to project. Never mirror entire snapshots.
    visible: HashMap<String, String>,
}

#[derive(Copy, Clone)]
struct NotifyOptions {
    agents: bool,
    owned: bool,
    force_attention: bool,
}

fn criteria(request: &Value) -> Value {
    let mut fields = json!({});
    for key in ["scope", "includeBackground", "filter", "order", "sort"] {
        if let Some(value) = request.get(key) {
            fields[key] = value.clone();
        }
    }
    fields
}

fn removal(agents: bool, id: &str) -> Value {
    if agents {
        json!({"kind":"remove","agentId":id})
    } else {
        json!({"kind":"remove","id":id})
    }
}

fn upsert(agents: bool, mut item: Value) -> Value {
    if agents {
        item["kind"] = json!("upsert");
        item
    } else {
        let mut payload = json!({"kind":"upsert"});
        payload["workspace"] = item;
        payload
    }
}

impl Directory {
    async fn observe(&mut self, h: &Host, id: &str, force_attention: bool) -> Result<Vec<Value>> {
        let mut lock = if let Some(scope) = self.scope {
            Some(scope.lock(h).await)
        } else {
            None
        };
        let mut request = self.criteria.clone();
        if force_attention
            && let Some(filter) = request.get_mut("filter").and_then(Value::as_object_mut)
        {
            // The event already identifies an attention transition. Remove the
            // persistent filter for this one read so an in-memory permission
            // request cannot race the SQL attention projection.
            filter.remove("requiresAttention");
        }
        let supports_background_agents = self.supports_background_agents;
        let all_providers = self.all_providers;
        let key = id.to_owned();
        let item = if self.agents {
            let pending = h
                .workers
                .lock()
                .await
                .get(id)
                .is_some_and(|w| w.pending.count() > 0);
            // Permission alerts and directory membership share one broadcast event. The
            // worker's in-memory pending map can lag that event by a scheduling turn, so
            // trust the correlated alert when reconciling a requiresAttention view.
            let attention = force_attention || pending;
            let row =
                h.db.call(move |db| {
                    db.agent_directory_member_view(
                        &key,
                        &request,
                        attention,
                        supports_background_agents,
                        all_providers,
                    )
                })
                .await?;
            if let Some(row) = row {
                Some(directory::agent_item(h, row).await)
            } else {
                None
            }
        } else {
            let pending = directory::attention(h).await;
            let heartbeats = h.background.heartbeat_counts();
            let terminals = h.terminal_activity.priorities().await;
            h.db.call(move |db| {
                db.workspace_directory_member_with_heartbeats(
                    &key,
                    &request,
                    &pending,
                    &terminals,
                    &heartbeats,
                )
            })
            .await?
            .map(|row| directory::workspace_item(h, row))
        };
        if item.is_none() && !self.visible.contains_key(id) {
            return Ok(Vec::new());
        }
        let version = if let (Some(scope), Some(index)) = (self.scope, lock.as_mut()) {
            let seq = index
                .replace(id, item.as_ref())
                .context("directory version unavailable")?;
            if seq <= self.head && !force_attention && item.is_some() {
                return Ok(Vec::new());
            }
            if seq > self.head + 1 && !force_attention {
                // A different socket may have indexed a newer snapshot first.
                // Deliver its intervening changes before advancing this cursor.
                drop(lock);
                return self.catch_up(h, scope).await;
            }
            if force_attention {
                // Pending permission state is process-local and has no durable
                // directory sequence. Deliver the correlated upsert without
                // advancing the persistent cursor; resolution will reconcile it.
                None
            } else {
                self.head = seq;
                Some((scope.generation(h), seq))
            }
        } else {
            None
        };
        let mut payload = if let Some(item) = item {
            self.remember(&item)?;
            upsert(self.agents, item)
        } else {
            self.visible.remove(id);
            removal(self.agents, id)
        };
        if let Some((generation, seq)) = version {
            payload["generation"] = json!(generation);
            payload["seq"] = json!(seq);
        }
        Ok(vec![payload])
    }

    async fn catch_up(&mut self, h: &Host, scope: Scope) -> Result<Vec<Value>> {
        let mut request = self.criteria.clone();
        request["type"] = json!(if self.agents {
            "fetch_agents_request"
        } else {
            "fetch_workspaces_request"
        });
        request["sync"] = json!({"generation":scope.generation(h),"afterSeq":self.head});
        let (mut page, seed) = directory_sync::read_for(
            h,
            &request,
            self.supports_background_agents,
            self.all_providers,
        )
        .await?;
        ensure!(
            page["sync"]["mode"] == "changes",
            "directory cursor expired during live delivery"
        );
        self.visible = seed.visible;
        self.head = seed.head;
        let mut frames = Vec::new();
        for mut item in page["entries"]
            .as_array_mut()
            .context("directory rows missing")?
            .drain(..)
        {
            let seq = item
                .as_object_mut()
                .and_then(|v| v.remove("syncSeq"))
                .context("directory sequence missing")?;
            let mut payload = upsert(self.agents, item);
            payload["generation"] = json!(scope.generation(h));
            payload["seq"] = seq;
            frames.push(payload);
        }
        for entry in page["sync"]["removals"]
            .as_array()
            .context("directory removals missing")?
        {
            let mut payload = removal(
                self.agents,
                entry["id"].as_str().context("invalid directory removal")?,
            );
            payload["generation"] = json!(scope.generation(h));
            payload["seq"] = entry["seq"].clone();
            frames.push(payload);
        }
        frames.sort_unstable_by_key(|entry| entry["seq"].as_u64());
        Ok(frames)
    }

    fn remember(&mut self, item: &Value) -> Result<()> {
        let (row, key) = if self.agents {
            (&item["agent"], "workspaceId")
        } else {
            (item, "projectId")
        };
        let id = row["id"].as_str().context("missing directory item")?;
        ensure!(
            self.visible.len() < 65_536 || self.visible.contains_key(id),
            "directory membership limit reached"
        );
        self.visible.insert(
            id.to_owned(),
            row[key]
                .as_str()
                .context("missing directory parent")?
                .to_owned(),
        );
        Ok(())
    }
}

impl Directories {
    pub fn install(
        &mut self,
        m: &Value,
        payload: &mut Value,
        owned: bool,
        seed: directory_sync::Seed,
    ) {
        let agents = matches!(seed.scope, Scope::Agents(..));
        // On a delta reconnect the client still holds unchanged rows.
        let view = Directory {
            agents,
            supports_background_agents: seed.supports_background_agents,
            all_providers: seed.all_providers,
            criteria: criteria(m),
            visible: seed.visible,
            scope: Some(seed.scope),
            head: seed.head,
        };
        self.attach(view, payload, owned);
    }

    fn attach(&mut self, view: Directory, payload: &mut Value, owned: bool) {
        if !owned {
            self.0.retain(|_, old| old.agents != view.agents);
        }
        let id = pilsner_domain::id("sub");
        payload["subscriptionId"] = json!(id);
        self.0.insert(id, view);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn release(&mut self, id: &str) {
        self.0.remove(id);
    }
    pub fn watches(&self, agents: bool) -> bool {
        self.0.values().any(|v| v.agents == agents)
    }
    pub fn register(
        &mut self,
        m: &Value,
        reply: &mut Value,
        owned: bool,
        supports_background_agents: bool,
        all_providers: bool,
    ) -> Result<()> {
        let agents = m["type"] == "fetch_agents_request";
        let criteria = criteria(m);
        let payload = &mut reply["message"]["payload"];
        let entries = payload["entries"]
            .as_array()
            .context("missing directory entries")?;
        if m["subscribe"].is_object() {
            let mut view = Directory {
                agents,
                supports_background_agents,
                all_providers,
                criteria,
                visible: HashMap::new(),
                scope: None,
                head: 0,
            };
            for item in entries {
                view.remember(item)?;
            }
            self.attach(view, payload, owned);
        } else if m["page"]["cursor"].is_string() {
            // A continuation page belongs to the already subscribed filter.
            for view in self
                .0
                .values_mut()
                .filter(|v| v.scope.is_none() && v.agents == agents && v.criteria == criteria)
            {
                for item in entries {
                    view.remember(item)?
                }
            }
        }
        Ok(())
    }

    pub async fn workspace(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
    ) -> Result<()> {
        self.notify(
            h,
            principal,
            ws,
            id,
            NotifyOptions {
                agents: false,
                owned: true,
                force_attention: false,
            },
        )
        .await
    }
    pub async fn agent(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        owned: bool,
    ) -> Result<()> {
        self.notify(
            h,
            principal,
            ws,
            id,
            NotifyOptions {
                agents: true,
                owned,
                force_attention: false,
            },
        )
        .await
    }
    pub async fn attention_agent(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        owned: bool,
    ) -> Result<()> {
        self.notify(
            h,
            principal,
            ws,
            id,
            NotifyOptions {
                agents: true,
                owned,
                force_attention: true,
            },
        )
        .await
    }
    pub async fn remove_attention_agent(
        &mut self,
        _h: &Host,
        _principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        owned: bool,
    ) -> Result<()> {
        for (sub, view) in &mut self.0 {
            if !view.agents || view.criteria["filter"]["requiresAttention"] != true {
                continue;
            }
            if !view.visible.contains_key(id) {
                continue;
            }
            view.visible.remove(id);
            deliver(
                ws,
                session_frame("agent_update", removal(true, id)),
                if owned { sub } else { "" },
            )
            .await?;
        }
        Ok(())
    }
    async fn notify(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        options: NotifyOptions,
    ) -> Result<()> {
        for (sub, view) in &mut self.0 {
            if view.agents != options.agents {
                continue;
            }
            let mut payloads = view.observe(h, id, options.force_attention).await?;
            if options.force_attention
                && options.agents
                && view.criteria["filter"]["requiresAttention"] == true
                && payloads.is_empty()
            {
                // Permission attention is an in-memory transition and may not
                // advance the directory version. Send the correlated snapshot
                // even when the durable membership index reports no delta.
                let payload = json!({
                    "kind": "upsert",
                    "agent": timeline::snapshot_for(h, id.to_owned()).await?,
                });
                view.remember(&payload)?;
                payloads.push(payload);
            }
            for payload in payloads {
                let (kind, method, resource) = if options.agents {
                    let key = payload["agentId"]
                        .as_str()
                        .or_else(|| payload["agent"]["id"].as_str())
                        .context("agent update lacks id")?;
                    (
                        "agent_update",
                        "fetch_agent_request",
                        json!({"agentId":key}),
                    )
                } else {
                    let key = payload["id"]
                        .as_str()
                        .or_else(|| payload["workspace"]["id"].as_str())
                        .context("workspace update lacks id")?;
                    (
                        "workspace_update",
                        "fetch_workspace_request",
                        json!({"workspaceId":key}),
                    )
                };
                principal.check(h.policy.as_ref(), method, &resource)?;
                deliver(
                    ws,
                    session_frame(kind, payload),
                    if options.owned { sub } else { "" },
                )
                .await?;
            }
        }
        Ok(())
    }
    pub async fn workspace_members(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        owned: bool,
    ) -> Result<()> {
        if !self.watches(true) {
            return Ok(());
        }
        // Reconcile the whole workspace after a visibility change, including
        // agents a socket first connected too late to see before archiving.
        // Re-read each row under the view's sequencing lock so an archive and
        // rapid restore cannot turn into an obsolete removal on another socket.
        let mut after = String::new();
        loop {
            let key = id.to_owned();
            let agents =
                h.db.call(move |db| db.workspace_agent_ids(&key, &after))
                    .await?;
            let Some(last) = agents.last() else { break };
            after = last.clone();
            for agent in agents {
                self.agent(h, principal, ws, &agent, owned).await?;
            }
        }
        Ok(())
    }
}
