//! Physical socket ownership. Legacy clients replace one aggregate timeline.
use super::*;
use pilsner_storage::TimelineHead;

const EVENT_KINDS: &[&str] = &[
    "project.update",
    "providers_snapshot_update",
    "agent_attention_required",
    "agent_permission_request",
    "agent_permission_resolved",
    "checkout_status_update",
    "script_status_update",
    "workspace_setup_progress",
    "agent.provider_subagents.update",
    "agent.background_work.update",
    "terminal_attention_required",
    "plugin.notification",
    "status.server_info",
    "status.daemon_config_changed",
    "status.plugin_catalog_changed",
    "status.plugin_settings_changed",
    "status.usage_report_changed",
    "activity_log",
    "hub.execution.agent.update",
    "hub.execution.agent.stream",
];

fn view_head(db: &Store, id: &str, rewind: bool) -> Result<Option<TimelineHead>> {
    let Some(mut head) = db.timeline_head(id)? else {
        return Ok(None);
    };
    if !rewind {
        let count = db.retirement_count(id, Some(head.seq))?;
        head.epoch
            .push_str(&pilsner_storage::retirement_suffix(count));
    }
    Ok(Some(head))
}

#[derive(Default)]
pub(super) struct Subscriptions {
    pub owned: bool,
    pub selective: bool,
    pub explicit_events: bool,
    pub project_updates: bool,
    pub(super) notification_owners: HashSet<String>,
    pub rewind: bool,
    pub timeline_items: timeline::ItemCapabilities,
    pub background_agents: bool,
    pub all_providers: bool,
    pub setup_observation: bool,
    pub setup_blocked: bool,
    pub(super) setups: HashMap<String, SetupSubscription>,
    pub paired_hosts: HashMap<String, [u8; 32]>,
    pub labels: HashMap<String, i64>,
    pub(super) provider_updates: HashMap<String, provider_installation_wire::Subscription>,
    pub timelines: HashMap<String, HashMap<String, TimelineHead>>,
    pub directories: directory_live::Directories,
    pub events: HashMap<String, HashSet<String>>,
    pub(super) creations: creation::Observers,
}
pub(super) struct SetupSubscription {
    workspace: String,
    stage: Option<SetupStage>,
    revision: u64,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum SetupStage {
    Blocked,
    Running,
    Finished,
}

impl SetupStage {
    fn read(snapshot: &Value) -> Option<Self> {
        match snapshot["status"].as_str()? {
            "blocked" => Some(Self::Blocked),
            "running" => Some(Self::Running),
            "completed" | "failed" => Some(Self::Finished),
            _ => None,
        }
    }
}

impl Subscriptions {
    pub fn setup_updates(
        &mut self,
        workspace: &str,
        snapshot: &Value,
        authorize: impl FnOnce(&Value) -> bool,
    ) -> Vec<(String, Value)> {
        let Some(stage) = SetupStage::read(snapshot) else {
            return Vec::new();
        };
        let revision = snapshot["setupRevision"].as_u64().unwrap_or(0);
        let current = |sub: &SetupSubscription| {
            sub.workspace == workspace
                && (sub.stage < Some(stage)
                    || stage == SetupStage::Running
                        && sub.stage == Some(stage)
                        && sub.revision < revision)
        };
        let global =
            !self.setup_observation && self.listeners("workspace_setup_progress").next().is_some();
        if !(global || self.setups.values().any(current))
            || !authorize(&json!({"workspaceId":workspace}))
        {
            return Vec::new();
        }
        let mut payload = json!({"workspaceId":workspace});
        for key in ["status", "detail", "error", "blockedSource"] {
            if let Some(value) = snapshot.get(key) {
                payload[key] = value.clone();
            }
        }
        if !self.setup_blocked && stage == SetupStage::Blocked {
            payload["status"] = json!("failed");
            payload["error"] = json!(
                "Workspace setup is blocked pending approval of code from a fork pull request. Update the client to review and run setup."
            );
            payload
                .as_object_mut()
                .expect("object payload")
                .remove("blockedSource");
        }
        let frame = session_frame("workspace_setup_progress", payload);
        if global {
            return self
                .event_targets("workspace_setup_progress")
                .map(|sub| (sub.to_owned(), frame.clone()))
                .collect();
        }
        // The host broadcast can hold a transition older than the reply snapshot.
        self.setups
            .iter_mut()
            .filter_map(|(sub, setup)| {
                if !current(setup) {
                    return None;
                }
                setup.stage = Some(stage);
                setup.revision = revision;
                Some((sub.to_owned(), frame.clone()))
            })
            .collect()
    }

    pub async fn project_changed(
        &mut self,
        h: &Host,
        principal: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        registered: bool,
        snapshots: &project_icons::Snapshots,
    ) -> Result<()> {
        if self.project_targets().next().is_some() {
            let key = id.to_owned();
            let scope = directory_sync::Scope::Projects;
            let mut index = scope.lock(h).await;
            let Some(record) = h.db.call(move |db| db.registered_project(&key)).await? else {
                // Delete may have committed before a queued upsert reaches this socket.
                return Ok(());
            };
            let binding = json!({"projectId":id});
            if principal
                .check(h.policy.as_ref(), "project.list.request", &binding)
                .is_err()
            {
                return Ok(());
            }
            let item = project_icons::event(h, principal, &record, snapshots).await?;
            let seq = index
                .replace(id, Some(&item))
                .context("project version limit")?;
            drop(index);
            for sub in self.project_targets() {
                if principal
                    .check(h.policy.as_ref(), "project.list.request", &binding)
                    .is_err()
                {
                    return Ok(());
                }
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

    pub async fn project_removed(
        &self,
        h: &Host,
        actor: &access::Principal,
        ws: &mut WebSocket,
        id: &str,
        seq: u64,
    ) -> Result<()> {
        let scope = directory_sync::Scope::Projects;
        let frame = session_frame(
            "project.update",
            json!({
                "kind":"remove","projectId":id,"generation":scope.generation(h),"seq":seq,
            }),
        );
        let binding = json!({"projectId":id});
        for subscription in self.project_targets() {
            if actor
                .check(h.policy.as_ref(), "project.list.request", &binding)
                .is_ok()
            {
                deliver(ws, frame.clone(), subscription).await?;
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
        let rewind = self.rewind;
        let (heads, candidates) =
            h.db.call(move |db| {
                let mut heads = HashMap::new();
                let mut candidates = Vec::new();
                for id in ids {
                    let Some(head) = view_head(db, &id, rewind)? else {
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
                h.reveal_pending_plans(principal, &mut agent).await;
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
                            if view_head(db, &id, rewind)?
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
                        | "handled_user_message"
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
        // A claimed prompt and the running status are one storage commit.
        // Clients must see the prompt before a directory snapshot starts its footer.
        let prompt_before_status = ev["kind"] == "user_message";
        if changed && !prompt_before_status {
            if ev["permission"]["type"] == "requested" {
                self.directories
                    .attention_agent(h, principal, ws, id, self.owned)
                    .await?;
            } else {
                self.directories
                    .agent(h, principal, ws, id, self.owned)
                    .await?;
            }
            if ev["permission"]["type"] == "resolved"
                && h.workers
                    .lock()
                    .await
                    .get(id)
                    .is_none_or(|worker| worker.pending.count() == 0)
            {
                self.directories
                    .remove_attention_agent(h, principal, ws, id, self.owned)
                    .await?;
            }
        }
        let seq = ev["seq"].as_i64();
        if !self.rewind
            && ev["kind"] == "rewind"
            && let Some(seq) = seq
            && self
                .timelines
                .values()
                .any(|agents| agents.get(id).is_some_and(|head| head.seq < seq))
        {
            principal.check(
                h.policy.as_ref(),
                "fetch_agent_timeline_request",
                &json!({"agentId":id}),
            )?;
            let agent = id.to_owned();
            let epoch =
                h.db.call(move |db| {
                    let (_, mut epoch) = db.timeline_binding(&agent)?;
                    epoch.push_str(&pilsner_storage::retirement_suffix(
                        db.retirement_count(&agent, Some(seq))?,
                    ));
                    Ok(epoch)
                })
                .await?;
            // A new subscription can already include this queued retirement.
            for agents in self.timelines.values_mut() {
                if let Some(head) = agents.get_mut(id)
                    && head.seq < seq
                {
                    head.epoch.clone_from(&epoch);
                    head.seq = seq;
                }
            }
        }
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
            if !principal.can_review_provider_requests() {
                return Ok(());
            }
            let provider = selected().next().map(|(_, head)| head.provider.clone());
            let resolution = event["type"] == "resolved";
            let kind = if resolution {
                "agent_permission_resolved"
            } else {
                "agent_permission_request"
            };
            let legacy = !self.owned && provider.is_some();
            let explicit = self.owned && self.listeners(kind).next().is_some();
            let stream = resolution && provider.is_some();
            if !legacy && !explicit && !stream {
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
            let frame = permissions::frame(id, &provider, event, h.plan_visible_to(principal, id))?;
            if stream {
                let body = &frame["message"]["payload"];
                let timestamp = chrono::Utc::now().to_rfc3339();
                for (sub, head) in selected() {
                    let message = session_frame(
                        "agent_stream",
                        json!({
                            "agentId":id,"timestamp":timestamp,"event":{
                                "type":"permission_resolved","provider":head.provider,
                                "requestId":body["requestId"],"resolution":body["resolution"],
                            },
                        }),
                    );
                    deliver(ws, message, sub).await?;
                }
            }
            if legacy {
                return send(ws, frame).await;
            }
            if explicit {
                for sub in self.listeners(kind) {
                    deliver(ws, frame.clone(), sub).await?;
                }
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
                if !self
                    .timeline_items
                    .supports(ev["kind"].as_str().unwrap_or_default())
                {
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
                let private_plan = if ev["kind"] == "permission_resolved"
                    && self.timeline_items.claude_plans
                    && h.plan_visible_to(principal, id)
                {
                    let agent = id.to_owned();
                    h.db.call(move |db| db.claude_plan_markdown(&agent, seq))
                        .await?
                } else {
                    None
                };
                let frame = match private_plan {
                    Some(text) => timeline::claude_plan_frame(ev, epoch, &text)?,
                    None => timeline::as_frame(ev, provider, epoch, self.timeline_items)?,
                };
                if let Some(frame) = frame {
                    deliver(ws, frame, sub).await?;
                }
            }
        }
        if prompt_before_status {
            self.directories
                .agent(h, principal, ws, id, self.owned)
                .await?;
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
        if id.is_empty() {
            return;
        }
        self.notification_owners.remove(id);
        self.paired_hosts.remove(id);
        self.labels.remove(id);
        self.provider_updates.remove(id);
        self.timelines.remove(id);
        self.directories.release(id);
        self.events.remove(id);
        self.creations.release(id);
        self.setups.remove(id);
    }

    pub fn full(&self) -> bool {
        self.timelines.len()
            + self.directories.len()
            + self.events.len()
            + self.creations.len()
            + self.paired_hosts.len()
            + self.labels.len()
            + self.provider_updates.len()
            + self.setups.len()
            >= 64
    }

    pub fn register(&mut self, m: &Value, reply: &mut Value) -> Result<()> {
        let kind = m["type"].as_str().unwrap_or("");
        let payload = &mut reply["message"]["payload"];
        match kind {
            "fetch_agents_request" | "fetch_workspaces_request" => {
                self.directories.register(
                    m,
                    reply,
                    self.owned,
                    self.background_agents,
                    self.all_providers,
                )?;
            }
            "workspace.setup.subscribe.request" => {
                ensure!(
                    self.owned && self.setup_observation,
                    "workspace setup observation requires owned subscriptions"
                );
                ensure!(!self.full(), "subscription limit reached");
                let workspace = m["workspaceId"].as_str().context("missing workspace ID")?;
                ensure!(
                    payload["workspaceId"] == workspace,
                    "workspace subscription response mismatch"
                );
                let id = pilsner_domain::id("sub");
                self.setups.insert(
                    id.clone(),
                    SetupSubscription {
                        workspace: workspace.to_owned(),
                        stage: SetupStage::read(&payload["snapshot"]),
                        revision: 0,
                    },
                );
                payload["subscriptionId"] = json!(id);
            }
            _ => (),
        }
        Ok(())
    }

    pub(super) fn event_capacity(&self) -> bool {
        !self.full() || (!self.owned && !self.events.is_empty())
    }

    pub(super) fn subscribe_events(&mut self, m: &Value) -> Result<Value> {
        let request_id = m["requestId"]
            .as_str()
            .filter(|id| !self.owned || !id.is_empty())
            .context("invalid event subscription request ID")?;
        let notifications = m
            .get("notifications")
            .map(|v| v.as_bool().context("invalid event notifications option"))
            .transpose()?
            .unwrap_or(false);
        // Older wire clients may send unrecognized entries. They grant no listener.
        let events: HashSet<_> = m["events"]
            .as_array()
            .context("invalid event subscriptions")?
            .iter()
            .filter_map(Value::as_str)
            .filter(|kind| EVENT_KINDS.contains(kind))
            .collect();
        ensure!(self.event_capacity(), "subscription limit reached");
        let id = pilsner_domain::id("sub");
        let payload = json!({"requestId":request_id,"subscriptionId":id});
        if !self.owned {
            self.events.clear();
            self.notification_owners.clear();
        }
        if notifications {
            self.notification_owners.insert(id.clone());
        }
        self.events
            .insert(id, events.into_iter().map(str::to_owned).collect());
        Ok(session_frame(
            "session.events.set_subscription.response",
            payload,
        ))
    }

    pub fn listeners<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a str> {
        self.events
            .iter()
            .filter(move |(_, events)| events.contains(kind))
            .map(|(id, _)| id.as_str())
    }

    // Both handshake modes acknowledge an owner ID. Only owned sockets
    // use it to demultiplex subsequent events.
    pub(super) fn event_targets<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a str> {
        self.listeners(kind)
            .map(|id| if self.owned { id } else { "" })
    }

    fn project_targets(&self) -> impl Iterator<Item = &str> {
        let implicit = !self.owned
            && self.project_updates
            && !self.explicit_events
            && self.listeners("project.update").next().is_none();
        self.event_targets("project.update")
            .chain(implicit.then_some(""))
    }
}

pub(super) async fn deliver(ws: &mut WebSocket, mut frame: Value, id: &str) -> Result<()> {
    if !id.is_empty() {
        frame["message"]["payload"]["subscriptionId"] = json!(id);
    }
    send(ws, frame).await
}

#[cfg(test)]
mod event_subscriptions {
    use super::*;

    #[test]
    fn malformed_requests_leave_legacy_listeners_and_notifications_unchanged() -> Result<()> {
        let mut subs = Subscriptions::default();
        let response = subs.subscribe_events(&json!({
            "requestId":"old", "events":["activity_log"], "notifications":true
        }))?;
        let owner = response["message"]["payload"]["subscriptionId"]
            .as_str()
            .unwrap();
        assert_eq!(response["message"]["payload"]["requestId"], "old");
        for invalid in [
            json!({"requestId":"new","events":["project.update"],"notifications":null}),
            json!({"requestId":"new","events":["project.update"],"notifications":"true"}),
            json!({"requestId":"new","events":"project.update"}),
            json!({"requestId":false,"events":[]}),
            json!({"requestId":"new"}),
        ] {
            assert!(subs.subscribe_events(&invalid).is_err());
            assert_eq!(subs.listeners("activity_log").collect::<Vec<_>>(), [owner]);
            assert!(subs.notification_owners.contains(owner));
            assert_eq!(subs.listeners("project.update").next(), None);
        }
        subs.release("");
        assert_eq!(subs.listeners("activity_log").next(), Some(owner));
        subs.subscribe_events(&json!({"requestId":"clear","events":[]}))?;
        assert_eq!(subs.listeners("activity_log").next(), None);
        assert!(subs.notification_owners.is_empty());
        Ok(())
    }

    #[test]
    fn accepts_all_pinned_categories_after_repetitions_and_ignores_unknown_entries() -> Result<()> {
        let mut subs = Subscriptions {
            owned: true,
            ..Default::default()
        };
        let mut events = vec![json!("project.update"); 70];
        events.extend([json!(false), json!("unknown")]);
        events.extend(EVENT_KINDS.iter().map(|kind| json!(kind)));
        events.extend([json!("another_unknown"), json!({"event":"project.update"})]);
        let reply = subs.subscribe_events(&json!({"requestId":"many","events":events}))?;
        let owner = reply["message"]["payload"]["subscriptionId"]
            .as_str()
            .unwrap();
        assert_eq!(reply["message"]["payload"]["requestId"], "many");
        assert_eq!(subs.events[owner].len(), EVENT_KINDS.len());
        for kind in EVENT_KINDS {
            assert_eq!(subs.listeners(kind).collect::<Vec<_>>(), [owner]);
        }
        assert_eq!(subs.listeners("unknown").count(), 0);
        assert!(
            subs.subscribe_events(&json!({"requestId":"","events":[]}))
                .is_err()
        );
        assert_eq!(subs.events.len(), 1);
        subs.release(owner);
        assert!(subs.events.is_empty());
        Ok(())
    }

    #[test]
    fn owner_cap_allows_legacy_replacement_only() -> Result<()> {
        let mut legacy = Subscriptions::default();
        legacy.subscribe_events(&json!({"requestId":"one","events":["activity_log"]}))?;
        for n in 0..63 {
            legacy.labels.insert(n.to_string(), 0);
        }
        assert!(legacy.full());
        let replacement =
            legacy.subscribe_events(&json!({"requestId":"two","events":["project.update"]}))?;
        assert_eq!(legacy.listeners("activity_log").next(), None);
        assert_eq!(
            legacy.listeners("project.update").next(),
            replacement["message"]["payload"]["subscriptionId"].as_str()
        );
        let mut modern = Subscriptions {
            owned: true,
            labels: legacy.labels,
            ..Default::default()
        };
        modern.subscribe_events(&json!({"requestId":"one","events":["activity_log"]}))?;
        assert!(modern.full());
        assert!(
            modern
                .subscribe_events(&json!({"requestId":"two","events":["project.update"]}))
                .is_err()
        );
        assert_eq!(modern.listeners("activity_log").count(), 1);
        assert_eq!(modern.listeners("project.update").count(), 0);
        Ok(())
    }
}

#[cfg(test)]
mod setup_subscriptions {
    use super::*;

    const EVENT_KIND: &str = "workspace_setup_progress";

    fn modern() -> Subscriptions {
        Subscriptions {
            owned: true,
            setup_observation: true,
            setup_blocked: true,
            ..Default::default()
        }
    }

    fn snapshot(status: &str) -> Value {
        json!({
            "status": status,
            "detail": {"type":"worktree_setup","worktreePath":"/fixture","branchName":"test","log":"","commands":[]},
            "error": null,
            "unused": "internal"
        })
    }

    fn subscribe(subs: &mut Subscriptions, workspace: &str, status: Option<&str>) -> String {
        let mut response = session_frame(
            "workspace.setup.subscribe.response",
            json!({"workspaceId":workspace,"snapshot":status.map(snapshot)}),
        );
        subs.register(
            &json!({"type":"workspace.setup.subscribe.request","workspaceId":workspace}),
            &mut response,
        )
        .unwrap();
        response["message"]["payload"]["subscriptionId"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn observe_events(subs: &mut Subscriptions) -> String {
        let response = subs.subscribe_events(
            &json!({"type":"session.events.set_subscription.request","requestId":"watch","events":[EVENT_KIND]}),
        ).unwrap();
        response["message"]["payload"]["subscriptionId"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn routes_only_to_current_subscribers_and_rechecks_the_workspace() {
        let mut owner = modern();
        let mut other_socket = modern();
        let first = subscribe(&mut owner, "one", Some("blocked"));
        let second = subscribe(&mut owner, "one", None);
        subscribe(&mut owner, "different", None);
        subscribe(&mut other_socket, "different", None);
        // Modern clients receive one update per workspace owner even if they also requested global events.
        observe_events(&mut owner);
        assert!(
            other_socket
                .setup_updates("one", &snapshot("running"), |_| {
                    panic!("must not authorize an event without a matching subscription")
                })
                .is_empty()
        );
        assert!(
            owner
                .setup_updates("one", &snapshot("running"), |request| {
                    assert_eq!(request, &json!({"workspaceId":"one"}));
                    false
                })
                .is_empty()
        );
        let updates = owner.setup_updates("one", &snapshot("running"), |_| true);
        assert_eq!(updates.len(), 2);
        for (id, frame) in updates {
            assert!(id == first || id == second);
            assert_eq!(frame["message"]["type"], EVENT_KIND);
            let payload = &frame["message"]["payload"];
            assert_eq!(payload["workspaceId"], "one");
            assert_eq!(payload["status"], "running");
            assert!(payload.get("unused").is_none());
        }
        owner.release(&first);
        let updates = owner.setup_updates("one", &snapshot("completed"), |_| true);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0, second);
        assert!(
            owner
                .setup_updates("one", &snapshot("running"), |_| true)
                .is_empty()
        );
        assert!(
            owner
                .setup_updates("one", &snapshot("failed"), |_| true)
                .is_empty()
        );
    }

    #[test]
    fn counts_workspace_owners_towards_the_socket_limit_and_seeds_the_reply_state() {
        let mut subs = modern();
        let first = subscribe(&mut subs, "one", Some("completed"));
        assert!(
            subs.setup_updates("one", &snapshot("running"), |_| true)
                .is_empty()
        );
        for _ in 1..63 {
            subscribe(&mut subs, "one", None);
        }
        assert!(!subs.full());
        observe_events(&mut subs);
        assert!(subs.full());
        let mut response = session_frame(
            "workspace.setup.subscribe.response",
            json!({"workspaceId":"one","snapshot":null}),
        );
        assert!(
            subs.register(
                &json!({"type":"workspace.setup.subscribe.request","workspaceId":"one"}),
                &mut response
            )
            .is_err()
        );
        subs.release(&first);
        assert!(!subs.full());
    }

    #[test]
    fn legacy_sockets_receive_only_explicit_events_with_compatible_status() {
        let mut legacy = Subscriptions::default();
        let mut response = session_frame(
            "workspace.setup.subscribe.response",
            json!({"workspaceId":"one","snapshot":null}),
        );
        assert!(
            legacy
                .register(
                    &json!({"type":"workspace.setup.subscribe.request"}),
                    &mut response
                )
                .is_err()
        );
        assert!(
            legacy
                .setup_updates("one", &snapshot("running"), |_| true)
                .is_empty()
        );
        observe_events(&mut legacy);
        let mut blocked = snapshot("blocked");
        blocked["blockedSource"] = json!({"kind":"change_request","forge":"fixture","number":2,"headRepository":"fixture/fork"});
        let events = legacy.setup_updates("one", &blocked, |_| true);
        assert_eq!(events.len(), 1);
        assert!(events[0].0.is_empty());
        assert_eq!(events[0].1["message"]["payload"]["status"], "failed");
        assert!(
            events[0].1["message"]["payload"]
                .get("blockedSource")
                .is_none()
        );
        legacy
            .subscribe_events(&json!({"requestId":"clear","events":[]}))
            .unwrap();
        assert!(
            legacy
                .setup_updates("one", &snapshot("running"), |_| true)
                .is_empty()
        );
    }
}
