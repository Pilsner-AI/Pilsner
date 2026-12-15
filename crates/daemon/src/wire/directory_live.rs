//! Request filters and membership are scoped to one physical socket.
use super::subscriptions::deliver;
use super::*;

#[derive(Default)]
pub(super) struct Directories(HashMap<String, Directory>);

struct Directory {
    agents: bool,
    criteria: Value,
    // Agent to workspace; workspace to project. Never mirror entire snapshots.
    visible: HashMap<String, String>,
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

impl Directory {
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
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn release(&mut self, id: &str) {
        self.0.remove(id);
    }
    pub fn watches(&self, agents: bool) -> bool {
        self.0.values().any(|v| v.agents == agents)
    }
    pub fn register(&mut self, m: &Value, reply: &mut Value, owned: bool) -> Result<()> {
        let agents = m["type"] == "fetch_agents_request";
        let criteria = criteria(m);
        let payload = &mut reply["message"]["payload"];
        let entries = payload["entries"]
            .as_array()
            .context("missing directory entries")?;
        if m["subscribe"].is_object() {
            let mut view = Directory {
                agents,
                criteria,
                visible: HashMap::new(),
            };
            for item in entries {
                view.remember(item)?;
            }
            if !owned {
                self.0.retain(|_, old| old.agents != agents);
            }
            let id = pilsner_domain::id("sub");
            payload["subscriptionId"] = json!(id);
            self.0.insert(id, view);
        } else if m["page"]["cursor"].is_string() {
            // A continuation page belongs to the already subscribed filter.
            for view in self
                .0
                .values_mut()
                .filter(|v| v.agents == agents && v.criteria == criteria)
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
        if !self.watches(false) {
            return Ok(());
        }
        let waiting = directory::attention(h).await;
        for (sub, view) in &mut self.0 {
            if view.agents {
                continue;
            }
            let request = view.criteria.clone();
            let key = id.to_owned();
            let pending = waiting.clone();
            let member =
                h.db.call(move |db| {
                    db.workspace_directory_member_with_attention(&key, &request, &pending)
                })
                .await?;
            let payload = if let Some(row) = member {
                let item = directory::workspace_item(row);
                view.remember(&item)?;
                json!({"kind":"upsert","workspace":item})
            } else if view.visible.remove(id).is_some() {
                json!({"kind":"remove","id":id})
            } else {
                continue;
            };
            principal.check(
                h.policy.as_ref(),
                "fetch_workspace_request",
                &json!({"workspaceId":id}),
            )?;
            deliver(ws, session_frame("workspace_update", payload), sub).await?;
        }
        Ok(())
    }

    pub async fn agent(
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
        let attention = h
            .workers
            .lock()
            .await
            .get(id)
            .is_some_and(|w| w.pending.count() > 0);
        for (sub, view) in &mut self.0 {
            if !view.agents {
                continue;
            }
            let request = view.criteria.clone();
            let key = id.to_owned();
            let row =
                h.db.call(move |db| db.agent_directory_member(&key, &request, attention))
                    .await?;
            let payload = if let Some(row) = row {
                let mut item = directory::agent_item(h, row).await;
                view.remember(&item)?;
                item["kind"] = json!("upsert");
                item
            } else if view.visible.remove(id).is_some() {
                json!({"kind":"remove","agentId":id})
            } else {
                continue;
            };
            principal.check(
                h.policy.as_ref(),
                "fetch_agent_request",
                &json!({"agentId":id}),
            )?;
            deliver(
                ws,
                session_frame("agent_update", payload),
                if owned { sub } else { "" },
            )
            .await?;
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
        let key = id.to_owned();
        let hidden =
            h.db.call(move |db| Ok(db.workspace(&key)?.archived))
                .await?;
        if hidden {
            for (sub, view) in &mut self.0 {
                if !view.agents {
                    continue;
                }
                let remove = view
                    .visible
                    .iter()
                    .filter(|(_, parent)| parent.as_str() == id)
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>();
                for agent in remove {
                    principal.check(
                        h.policy.as_ref(),
                        "fetch_agent_request",
                        &json!({"agentId":agent}),
                    )?;
                    view.visible.remove(&agent);
                    deliver(
                        ws,
                        session_frame("agent_update", json!({"kind":"remove","agentId":agent})),
                        if owned { sub } else { "" },
                    )
                    .await?;
                }
            }
            return Ok(());
        }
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
