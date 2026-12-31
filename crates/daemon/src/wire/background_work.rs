//! Daemon-owned background work. The cache is a view; each stop also checks
//! the durable activation under its owning service's lock.
mod native;
use super::{Host, WebSocket, session_frame, subscriptions};
use crate::{
    access::{AccessPolicy, Origin, Principal},
    change_request_watches::BackgroundWatch,
    password,
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use pilsner_automation::{BackgroundHeartbeat, Store as Schedules};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::Mutex;
use uuid::Uuid;

pub(super) const LIST: &str = "agent.background_work.list.request";
pub(super) const STOP: &str = "agent.background_work.stop.request";
const UPDATE: &str = "agent.background_work.update";
const GONE: &str = "Background work is no longer available to stop";

#[derive(Clone, Eq, PartialEq)]
enum Source {
    Heartbeat(BackgroundHeartbeat),
    Watch(BackgroundWatch),
}

impl Source {
    fn key(&self) -> (&str, String) {
        match self {
            Self::Heartbeat(job) => (&job.agent, format!("heartbeat:{}", job.id)),
            Self::Watch(watch) => (
                &watch.agent,
                format!("daemon:change-request-watch:{}", watch.url),
            ),
        }
    }

    fn describe(&self, id: &str) -> Result<Value> {
        let (kind, description, timestamp) = match self {
            Self::Heartbeat(job) => (
                "heartbeat",
                (!job.name.is_empty()).then(|| job.name.clone()),
                DateTime::from_timestamp(job.created_at, 0),
            ),
            Self::Watch(watch) => (
                "monitor",
                Some(format!("Watching {}", watch.url)),
                DateTime::from_timestamp_millis(watch.started_at),
            ),
        };
        Ok(json!({"id":id,"kind":kind,"description":description,
            "startedAt":timestamp.context("Invalid background work timestamp")?.to_rfc3339()}))
    }
}

#[derive(Clone, Eq, PartialEq)]
struct Entry {
    source: Source,
    token: String,
}

type Items = BTreeMap<String, Arc<Entry>>;
#[derive(Default)]
pub(crate) struct Inventory {
    entries: RwLock<BTreeMap<String, Items>>,
    pub(crate) native: native::Jobs,
    heartbeats: RwLock<Arc<BTreeMap<String, u32>>>,
    sync: Mutex<()>,
}

impl Inventory {
    fn items(&self, agent: &str) -> Items {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn summary(&self, agent: &str) -> Option<Value> {
        let entries = self.entries.read().unwrap_or_else(|e| e.into_inner());
        let items = entries.get(agent);
        let count = items.map_or(0, Items::len) + self.native.count(agent);
        if count == 0 {
            return None;
        }
        let heartbeats = items
            .into_iter()
            .flat_map(Items::values)
            .filter(|i| matches!(i.source, Source::Heartbeat(_)))
            .count();
        let mut summary = json!({"count":count});
        if heartbeats > 0 {
            summary["heartbeatCount"] = json!(heartbeats);
            summary["runningCount"] = json!(count - heartbeats);
        }
        Some(summary)
    }

    pub(super) fn heartbeat_counts(&self) -> Arc<BTreeMap<String, u32>> {
        self.heartbeats
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    async fn update_heartbeat_counts(
        &self,
        h: &Host,
        schedules: &[BackgroundHeartbeat],
    ) -> Result<()> {
        let mut next = BTreeMap::new();
        for row in schedules {
            *next.entry(row.agent.clone()).or_default() += 1;
        }
        let previous = self.heartbeat_counts();
        if *previous != next {
            let changed = previous
                .keys()
                .chain(next.keys())
                .filter(|id| previous.get(*id) != next.get(*id))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .cloned()
                .collect::<Vec<_>>();
            let workspaces =
                h.db.call(move |db| db.heartbeat_workspaces(&changed))
                    .await?;
            *self.heartbeats.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(next);
            if !workspaces.is_empty() {
                let _ = h
                    .events
                    .send(json!({"workspaceHeartbeatsChanged":workspaces}));
            }
        }
        Ok(())
    }

    pub(super) async fn refresh(&self, h: &Host) -> Result<()> {
        let _guard = self.sync.lock().await;
        let home = h.home.clone();
        let schedules = tokio::task::spawn_blocking(move || {
            Schedules::active_heartbeats(&home, Utc::now().timestamp())
        })
        .await??;
        self.update_heartbeat_counts(h, &schedules).await?;
        let watches = h.watches.background().await?;
        let sources = schedules
            .into_iter()
            .map(Source::Heartbeat)
            .chain(watches.into_iter().map(Source::Watch));
        let mut previous = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let mut next = BTreeMap::<String, Items>::new();
        for source in sources {
            let (agent, key) = source.key();
            let group = next.entry(agent.to_owned()).or_default();
            let entry = previous
                .get(agent)
                .and_then(|items| items.get(&key))
                .filter(|old| old.source == source)
                .cloned()
                .unwrap_or_else(|| {
                    Arc::new(Entry {
                        source,
                        token: Uuid::new_v4().to_string(),
                    })
                });
            ensure!(
                group.insert(key, entry).is_none(),
                "Duplicate background work"
            );
        }
        let changed: Vec<_> = previous
            .keys()
            .filter(|id| !next.contains_key(*id))
            .chain(
                next.iter()
                    .filter(|(id, items)| previous.get(*id) != Some(*items))
                    .map(|(id, _)| id),
            )
            .cloned()
            .collect();
        if !changed.is_empty() {
            *previous = next;
            drop(previous);
            let _ = h.events.send(json!({"backgroundChanged":changed}));
        }
        Ok(())
    }
}

impl Host {
    pub(crate) async fn poll_background_work(self: Arc<Self>) {
        let mut stop = self.stop.subscribe();
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut failed = false;
        while !*stop.borrow() {
            tokio::select! {
                _=stop.changed()=>break,
                _=timer.tick()=> {
                    self.background.native.expire_mock_shells(&self.events);
                    let error=self.background.refresh(&self).await.is_err();
                    if error && !failed {
                        tracing::warn!("Background inventory unavailable");
                    }
                    failed=error;
                }
            }
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
struct Scope {
    agent: String,
    workspace: String,
}

impl Scope {
    async fn resolve(h: &Host, id: &str) -> Result<Self> {
        ensure!(!id.is_empty() && id.len() <= 256, "Invalid owner");
        let agent = id.to_owned();
        h.db.call(move |db| {
            let target = db.agent(&agent)?;
            ensure!(
                !target.archived && !db.workspace(&target.workspace_id)?.archived,
                "Inactive owner"
            );
            Ok(Self {
                agent,
                workspace: target.workspace_id,
            })
        })
        .await
    }

    fn binding(&self) -> Value {
        json!({"id":self.agent,"agentId":self.agent,"workspaceId":self.workspace})
    }

    fn read(
        &self,
        policy: &dyn AccessPolicy,
        actor: &Principal,
        lease: Option<&password::Lease>,
    ) -> Result<()> {
        if let Some(lease) = lease {
            ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
        }
        actor.check(policy, "connect", &Value::Null)?;
        actor.check(
            policy,
            "workspace.get",
            &json!({"id":self.workspace,"workspaceId":self.workspace}),
        )?;
        let target = self.binding();
        actor.check(policy, "agent.get", &target)?;
        actor.check(policy, LIST, &target)
    }

    fn native_stop_scope(
        &self,
        policy: &dyn AccessPolicy,
        actor: &Principal,
        lease: Option<&password::Lease>,
        item: &str,
    ) -> Result<()> {
        self.read(policy, actor, lease)?;
        ensure!(
            matches!(
                actor.origin,
                Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
            ) && actor.session.is_none(),
            "Local agent owner required"
        );
        let mut target = self.binding();
        target["itemId"] = json!(item);
        actor.check(policy, STOP, &target)
    }

    fn stop(
        &self,
        policy: &dyn AccessPolicy,
        actor: &Principal,
        lease: Option<&password::Lease>,
        source: &Source,
    ) -> Result<()> {
        self.read(policy, actor, lease)?;
        ensure!(
            matches!(
                actor.origin,
                Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
            ) && actor.session.is_none(),
            "Local automation owner required"
        );
        let mut target = self.binding();
        let (owner, key) = source.key();
        ensure!(owner == self.agent, "Different background owner");
        target["itemId"] = json!(key);
        if let Source::Heartbeat(job) = source {
            target["scheduleId"] = json!(job.id);
            actor.check(policy, "schedule/delete", &target)?;
        }
        actor.check(policy, STOP, &target)
    }
}

async fn project(
    h: &Host,
    actor: &Principal,
    lease: Option<&password::Lease>,
    scope: &Scope,
) -> Result<Vec<Value>> {
    let policy = h.policy.as_ref();
    scope.read(policy, actor, lease)?;
    let items = h.background.items(&scope.agent);
    let mut payload = Vec::with_capacity(items.len());
    for (id, entry) in items {
        let mut target = scope.binding();
        let mut can_stop = scope.stop(policy, actor, lease, &entry.source).is_ok();
        match &entry.source {
            Source::Heartbeat(job) => {
                target["scheduleId"] = json!(job.id);
                if actor.check(policy, "schedule/inspect", &target).is_err() {
                    continue;
                }
            }
            Source::Watch(watch) => {
                target["url"] = json!(watch.url);
                if watch.workspace != scope.workspace
                    || actor.check(policy, "forge.inspect", &target).is_err()
                {
                    continue;
                }
                can_stop = can_stop && h.can_stop_background_watch(actor, watch).await;
            }
        }
        let mut row = entry.source.describe(&id)?;
        if can_stop {
            row["canStop"] = json!(true);
            row["stopToken"] = json!(entry.token);
        }
        payload.push(row);
    }
    ensure!(
        Scope::resolve(h, &scope.agent).await? == *scope,
        "Background owner changed"
    );
    scope.read(policy, actor, lease)?;
    payload.extend(
        h.background
            .native
            .project(&scope.agent, &scope.workspace, true)
            .into_iter()
            .map(|mut item| {
                let id = item["id"].as_str().unwrap_or_default();
                if scope.native_stop_scope(policy, actor, lease, id).is_err() {
                    let fields = item.as_object_mut().expect("native job item");
                    for key in ["command", "canStop", "stopToken"] {
                        fields.remove(key);
                    }
                }
                item
            }),
    );
    Ok(payload)
}

async fn stop(
    h: &Arc<Host>,
    actor: &Principal,
    lease: Option<&password::Lease>,
    scope: &Scope,
    request: &Value,
) -> Result<()> {
    let id = request["itemId"].as_str().context("Missing work item")?;
    let token = request["stopToken"]
        .as_str()
        .context("Missing stop token")?;
    let Some(entry) = h.background.items(&scope.agent).remove(id) else {
        scope.native_stop_scope(h.policy.as_ref(), actor, lease, id)?;
        let worker = h
            .workers
            .lock()
            .await
            .get(&scope.agent)
            .cloned()
            .context("Work unavailable")?;
        let _dispatch = worker.dispatch.lock().await;
        ensure!(
            Scope::resolve(h, &scope.agent).await? == *scope,
            "Background owner changed"
        );
        ensure!(!*worker.closing.borrow(), "Worker closing");
        scope.native_stop_scope(h.policy.as_ref(), actor, lease, id)?;
        let (process, job) = h
            .background
            .native
            .control(&scope.agent, &scope.workspace, id, token)
            .context("Work changed")?;
        worker.runtime.stop_native_job(process, job).await?;
        return Ok(());
    };
    ensure!(entry.token == token, "Work changed");
    scope.stop(h.policy.as_ref(), actor, lease, &entry.source)?;
    match &entry.source {
        Source::Watch(watch) => {
            ensure!(watch.workspace == scope.workspace, "Workspace changed");
            h.stop_background_watch(actor, watch).await?;
        }
        Source::Heartbeat(job) => {
            let _guard = h.agent_target_edits.clone().lock_owned().await;
            ensure!(
                Scope::resolve(h, &scope.agent).await? == *scope,
                "Background owner changed"
            );
            let home = h.home.clone();
            let actor = actor.clone();
            let policy = h.policy.clone();
            let scope = scope.clone();
            let job = job.clone();
            let shutdown = h.stop.subscribe();
            tokio::task::spawn_blocking(move || {
                let _guard = _guard;
                Schedules::open(&home)?.stop_active_heartbeat(&job, Utc::now().timestamp(), || {
                    ensure!(!*shutdown.borrow(), "Stopping");
                    scope.stop(policy.as_ref(), &actor, None, &entry.source)
                })
            })
            .await??;
        }
    }
    Ok(())
}

fn response(m: &Value, result: Result<Vec<Value>>) -> Value {
    let mut body = json!({"agentId":m["agentId"].as_str().unwrap_or_default(),"requestId":m["requestId"],"error":null});
    if m["type"] == STOP {
        body["itemId"] = json!(m["itemId"].as_str().unwrap_or_default());
        if result.is_err() {
            body["error"] = json!(GONE);
        }
        session_frame("agent.background_work.stop.response", body)
    } else {
        if result.is_err() {
            body["error"] = json!("Background work unavailable");
        }
        body["items"] = Value::Array(result.unwrap_or_default());
        session_frame("agent.background_work.list.response", body)
    }
}

pub(super) fn refused(m: &Value) -> Value {
    response(m, Err(anyhow::anyhow!("Unavailable")))
}

pub(super) async fn reply(
    h: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    request: Value,
) -> Value {
    let result: Result<Vec<Value>> = async {
        let _permit = h.history_reads.try_acquire()?;
        let id = request["agentId"]
            .as_str()
            .context("Missing background owner")?;
        let scope = Scope::resolve(&h, id).await?;
        scope.read(h.policy.as_ref(), &actor, lease.as_ref())?;
        h.background.refresh(&h).await?;
        if request["type"] == STOP {
            stop(&h, &actor, lease.as_ref(), &scope, &request).await?;
            // The stop is already durable. A later poll can retry a failed refresh.
            let _ = h.background.refresh(&h).await;
            Ok(Vec::new())
        } else {
            project(&h, &actor, lease.as_ref(), &scope).await
        }
    }
    .await;
    response(&request, result)
}

impl subscriptions::Subscriptions {
    pub(super) async fn background_work(
        &mut self,
        h: &Host,
        actor: &Principal,
        lease: Option<&password::Lease>,
        ws: &mut WebSocket,
        owners: &[Value],
    ) -> Result<()> {
        let watching = self.listeners(UPDATE).next().is_some();
        if !watching && !self.directories.watches(true) {
            return Ok(());
        }
        for id in owners.iter().filter_map(Value::as_str) {
            let Ok(scope) = Scope::resolve(h, id).await else {
                continue;
            };
            if scope.read(h.policy.as_ref(), actor, lease).is_err() {
                continue;
            }
            if watching && let Ok(items) = project(h, actor, lease, &scope).await {
                let payload = json!({"agentId":id,"items":items});
                for sub in self.event_targets(UPDATE) {
                    scope.read(h.policy.as_ref(), actor, lease)?;
                    subscriptions::deliver(ws, session_frame(UPDATE, payload.clone()), sub).await?;
                }
            }
            if self.directories.watches(true) {
                self.directories.agent(h, actor, ws, id, self.owned).await?;
            }
        }
        Ok(())
    }
}
