//! A local owner can grant one fixed Hub trigger permission to queue a Swarm.
//! The grant is volatile. Its admission and report receipts are durable.
use super::{Host, Origin, hub_pickup, pairing, session_frame, swarm::schedule};
use crate::access::Principal;
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use pilsner_automation::{HubSwarmRequest, HubSwarmReservation, Schedule, Spec, Store, Target};
use pilsner_domain::swarm::HubSwarmSchedule;
use pilsner_hub_connector::{
    Record, Registration, RegistrationGuard, load,
    status::{self, swarm_schedule as hub},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
mod outcomes;

const UNAVAILABLE: &str = "Hub Swarm pickup unavailable";
const PERMISSION: &str = "swarm.hub.dispatch";
const TTL: Duration = Duration::from_secs(90);

pub(super) fn available(host: &Host, actor: &Principal, owner: bool) -> bool {
    hub_pickup::available(host, actor, owner)
        && schedule::owner(host, actor)
        && actor
            .check(host.policy.as_ref(), PERMISSION, &Value::Null)
            .is_ok()
}

#[derive(PartialEq, Eq)]
struct Scope {
    worker: Registration,
    spec: Spec,
    schedule: String,
    max_runs: u32,
    expires: i64,
    created: i64,
}

fn binding(
    target: &Target,
    worker: &Registration,
    id: &str,
    trigger: String,
    revision: i64,
) -> Result<hub::Review> {
    let Target::Swarm {
        swarm_id,
        workspace_id,
        target_host_id,
        policy_revision,
        definition_digest,
    } = target
    else {
        anyhow::bail!(UNAVAILABLE)
    };
    let review = hub::Review {
        trigger,
        revision,
        workspace: workspace_id.clone(),
        target: HubSwarmSchedule {
            worker: worker.id,
            schedule_id: id.to_owned(),
            swarm_id: swarm_id.clone(),
            target_host_id: target_host_id.clone(),
            policy_revision: *policy_revision,
            definition_digest: definition_digest.clone(),
        },
    };
    review.validate(worker)?;
    Ok(review)
}

async fn snapshot(host: &Host, id: &str) -> Result<(Arc<Scope>, Schedule)> {
    let home = host.home.clone();
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        let worker=load(&home)?.context(UNAVAILABLE)?;
        let job=Store::open(&home)?.get(&id)?;
        ensure!(matches!(&job.spec.target,Target::Swarm{workspace_id,..} if worker.workspaces.contains(workspace_id))
            && worker.pending_workspaces.is_none(),UNAVAILABLE);
        let scope=Arc::new(Scope{worker,spec:job.spec.clone(),schedule:id,max_runs:job.max_runs.context(UNAVAILABLE)?,
            expires:job.expires_at.context(UNAVAILABLE)?,created:job.created_at});
        Ok((scope,job))
    }).await?
}

struct Permit {
    scope: Arc<Scope>,
    review: hub::Review,
    live: Mutex<bool>,
}
impl Permit {
    fn close(&self) {
        if let Ok(mut live) = self.live.lock() {
            *live = false;
        }
    }
    fn active(&self) -> bool {
        self.live.lock().is_ok_and(|live| *live)
    }
}
struct Entry {
    permit: Arc<Permit>,
    health: &'static str,
    last_run: Option<String>,
    last_poll: Option<i64>,
}

#[derive(Default)]
pub(crate) struct Pickups(Mutex<HashMap<String, Entry>>);
impl Pickups {
    pub(super) fn stop(&self, id: &str) {
        if let Ok(mut entries) = self.0.lock()
            && let Some(entry) = entries.remove(id)
        {
            entry.permit.close();
        }
    }
}

struct Observed {
    at: Instant,
    request: String,
    scope: Arc<Scope>,
    permit: Option<Arc<Permit>>,
    count: u32,
    updated: i64,
    runnable: bool,
}
#[derive(Default)]
pub(super) struct Review {
    observed: Option<Observed>,
    used: HashSet<String>,
}

async fn authorize(host: &Arc<Host>, actor: &Principal, spec: &Spec) -> Result<()> {
    let params = spec.request().1;
    actor.check(host.policy.as_ref(), "schedule/inspect", &params)?;
    actor.check(host.policy.as_ref(), PERMISSION, &params)?;
    schedule::review(host, actor, params, "schedule/run-once").await
}

impl Review {
    pub(super) async fn reply(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        owner: bool,
        m: &Value,
        len: usize,
    ) -> Value {
        let kind = m["type"].as_str().unwrap_or_default();
        let result = self.perform(host, actor, owner, m, len).await;
        session_frame(&format!("{kind}/response"),result.unwrap_or_else(|_|json!({
            "requestId":if pairing::valid_id(&m["requestId"]){&m["requestId"]}else{&Value::Null},
            "error":"unavailable"
        })))
    }

    async fn perform(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        owner: bool,
        m: &Value,
        len: usize,
    ) -> Result<Value> {
        let prior = self.observed.take();
        let set = m["type"] == "schedule/swarm-hub-set";
        ensure!(
            len <= 4096
                && pairing::valid_id(&m["requestId"])
                && available(host, actor, owner)
                && m.as_object()
                    .is_some_and(|o| o.len() == if set { 7 } else { 3 }),
            UNAVAILABLE
        );
        let request = m["requestId"].as_str().context(UNAVAILABLE)?;
        let id = m["scheduleId"]
            .as_str()
            .filter(|id| pilsner_domain::experiment::HubExperimentSchedule::valid_schedule_id(id))
            .context(UNAVAILABLE)?;
        let change = if set {
            let seen = prior.context(UNAVAILABLE)?;
            ensure!(
                seen.scope.schedule == id
                    && seen.at.elapsed() < TTL
                    && m["reviewedRequestId"] == seen.request
                    && seen.request != request
                    && m["enabled"].as_bool() == Some(seen.permit.is_none()),
                UNAVAILABLE
            );
            if seen.permit.is_none() {
                ensure!(seen.runnable, UNAVAILABLE);
                let observed = &seen.scope;
                let target = binding(
                    &observed.spec.target,
                    &observed.worker,
                    id,
                    m["trigger"].as_str().context(UNAVAILABLE)?.to_owned(),
                    m["revision"].as_i64().context(UNAVAILABLE)?,
                )?;
                ensure!(current_worker(host).await? == observed.worker, UNAVAILABLE);
                hub::verify_trigger(&observed.worker, &target).await?;
            }
            Some(seen)
        } else {
            ensure!(
                self.used.len() < 512 && self.used.insert(request.to_owned()),
                UNAVAILABLE
            );
            None
        };
        let (scope, job) = snapshot(host, id).await?;
        let approved = authorize(host, actor, &scope.spec).await.is_ok();
        let now = Utc::now().timestamp();
        let runnable = approved && job.enabled && !job.completed(now);
        ensure!(available(host, actor, owner), UNAVAILABLE);
        let mut map = host
            .hub_swarm_pickups
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        if map
            .get(id)
            .is_some_and(|e| e.permit.scope != scope || !e.permit.active() || !runnable)
            && let Some(entry) = map.remove(id)
        {
            entry.permit.close();
        }
        if let Some(seen) = change {
            ensure!(seen.scope == scope && seen.at.elapsed() < TTL, UNAVAILABLE);
            let review = binding(
                &scope.spec.target,
                &scope.worker,
                id,
                m["trigger"].as_str().context(UNAVAILABLE)?.to_owned(),
                m["revision"].as_i64().context(UNAVAILABLE)?,
            )?;
            if let Some(previous) = seen.permit {
                let current = map.get(id).context(UNAVAILABLE)?;
                ensure!(
                    Arc::ptr_eq(&previous, &current.permit) && previous.review == review,
                    UNAVAILABLE
                );
                previous.close();
                map.remove(id);
            } else {
                ensure!(
                    runnable
                        && seen.runnable
                        && seen.count == job.run_count
                        && seen.updated == job.updated_at
                        && !map.contains_key(id)
                        && map.len() < 16,
                    UNAVAILABLE
                );
                let permit = Arc::new(Permit {
                    scope: scope.clone(),
                    review,
                    live: Mutex::new(true),
                });
                map.insert(
                    id.to_owned(),
                    Entry {
                        permit: permit.clone(),
                        health: "starting",
                        last_run: None,
                        last_poll: None,
                    },
                );
                tokio::spawn(listen(host.clone(), actor.clone(), permit));
            }
        }
        let current = map.get(id);
        let mut result = scope.spec.request().1;
        let expiry = DateTime::<Utc>::from_timestamp(scope.expires, 0).context(UNAVAILABLE)?;
        let facts = json!({"requestId":request,"scheduleId":id,"workerId":scope.worker.id,"hubOrigin":scope.worker.origin,
            "enabled":current.is_some(),"runnable":runnable,"runCount":job.run_count,"maxRuns":scope.max_runs,
            "expiresAt":expiry.to_rfc3339(),"reviewExpiresAt":now+TTL.as_secs() as i64,
            "health":current.map_or("disabled",|entry|entry.health)});
        result
            .as_object_mut()
            .context(UNAVAILABLE)?
            .extend(facts.as_object().unwrap().clone());
        if let Some(entry) = current {
            result["trigger"] = json!(entry.permit.review.trigger);
            result["revision"] = json!(entry.permit.review.revision);
            if let Some(at) = entry.last_poll {
                result["lastPollAt"] = json!(at);
            }
            if let Some(run) = &entry.last_run {
                result["lastRunId"] = json!(run);
            }
        }
        if !set {
            self.observed = Some(Observed {
                at: Instant::now(),
                request: request.to_owned(),
                scope,
                permit: current.map(|e| e.permit.clone()),
                count: job.run_count,
                updated: job.updated_at,
                runnable,
            });
        }
        Ok(result)
    }
}

async fn listen(host: Arc<Host>, actor: Principal, permit: Arc<Permit>) {
    let mut stop = host.stop.subscribe();
    let id = &permit.scope.schedule;
    let mut errors = 0u32;
    loop {
        if *stop.borrow() || !permit.active() || !available(&host, &actor, true) {
            break;
        }
        let Ok((scope, job)) = snapshot(&host, id).await else {
            break;
        };
        if scope != permit.scope
            || !job.enabled
            || job.completed(Utc::now().timestamp())
            || authorize(&host, &actor, &scope.spec).await.is_err()
        {
            break;
        }
        let result = poll(&host, &actor, &permit).await;
        if let Ok(mut map) = host.hub_swarm_pickups.0.lock() {
            let Some(entry) = map
                .get_mut(id)
                .filter(|entry| Arc::ptr_eq(&permit, &entry.permit))
            else {
                break;
            };
            entry.last_poll = Some(Utc::now().timestamp());
            match result {
                Ok(run) => {
                    errors = 0;
                    entry.health = "ready";
                    if run.is_some() {
                        entry.last_run = run;
                    }
                }
                Err(_) => {
                    errors = (errors + 1).min(4);
                    entry.health = "unavailable";
                }
            }
        }
        tokio::select! {
            _=stop.wait_for(|state|*state)=>break,
            _=tokio::time::sleep(Duration::from_secs(3<<errors))=>{}
        }
    }
    permit.close();
    if let Ok(mut map) = host.hub_swarm_pickups.0.lock()
        && map
            .get(id)
            .is_some_and(|entry| Arc::ptr_eq(&permit, &entry.permit))
    {
        map.remove(id);
    }
}

async fn committed(host: &Host, request: &HubSwarmRequest) -> Result<Option<String>> {
    let key = request.key()?;
    let Target::Swarm {
        swarm_id,
        policy_revision,
        definition_digest,
        ..
    } = request.target.clone()
    else {
        anyhow::bail!(UNAVAILABLE)
    };
    host.db
        .call(move |db| {
            db.scheduled_swarm_receipt(&swarm_id, &key, policy_revision, &definition_digest)
        })
        .await
}

async fn record(host: &Host, request: HubSwarmRequest, receipt: Option<String>) -> Result<()> {
    let home = host.home.clone();
    tokio::task::spawn_blocking(move || {
        Store::open(&home)?.acknowledge_swarm_report(
            &request,
            receipt.as_deref(),
            Utc::now().timestamp(),
        )
    })
    .await?
}

async fn current_worker(host: &Host) -> Result<Registration> {
    let home = host.home.clone();
    tokio::task::spawn_blocking(move || load(&home)?.context(UNAVAILABLE)).await?
}

async fn poll(host: &Arc<Host>, actor: &Principal, permit: &Arc<Permit>) -> Result<Option<String>> {
    let scope = &permit.scope;
    let worker = &scope.worker;
    status::verify(worker).await?;
    ensure!(permit.active(), UNAVAILABLE);
    let Some(job) = hub::claim(worker, &permit.review).await? else {
        return Ok(None);
    };
    let proof = hub::binding(worker, &permit.review, &job).await?;
    let request = HubSwarmRequest {
        origin: worker.origin.clone(),
        worker: worker.id,
        run: job.run_id,
        trigger: proof.trigger,
        revision: proof.revision,
        schedule: scope.schedule.clone(),
        target: scope.spec.target.clone(),
    };
    let deadline = proof.expires_ms.min(scope.expires.saturating_mul(1000));
    let receipt = admit(host, actor, permit, request.clone(), deadline).await?;
    ensure!(current_worker(host).await? == *worker, UNAVAILABLE);
    hub::report(worker, &permit.review, &job, receipt.as_deref()).await?;
    record(host, request, receipt).await?;
    Ok(Some(job.run_id.to_string()))
}

async fn admit(
    host: &Arc<Host>,
    actor: &Principal,
    permit: &Arc<Permit>,
    request: HubSwarmRequest,
    deadline: i64,
) -> Result<Option<String>> {
    let home = host.home.clone();
    let approval = permit.clone();
    let reservation = request.clone();
    let (mut store,attempt,guard)=tokio::task::spawn_blocking(move || -> Result<_>{
        let guard=RegistrationGuard::acquire(&home)?;
        ensure!(matches!(guard.current()?,Some(Record::Registered(worker)) if worker==approval.scope.worker),UNAVAILABLE);
        let mut store=Store::open(&home)?;
        let now=Utc::now();
        ensure!(now.timestamp_millis()<deadline && approval.active(),UNAVAILABLE);
        let attempt=store.reserve_hub_swarm(&reservation,now.timestamp())?;
        Ok((store,attempt,guard))
    }).await??;
    let HubSwarmReservation::Start(invocation) = attempt else {
        return committed(host, &request).await;
    };
    let key = invocation.key.clone();
    let params = invocation.schedule.spec.request().1;
    let actor = actor.clone();
    let pinned = permit.clone();
    let authority = host.clone();
    let result = host
        .db
        .call(move |db| {
            let _registration = guard;
            let live = pinned
                .live
                .lock()
                .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
            ensure!(*live && available(&authority, &actor, true), UNAVAILABLE);
            actor.check(authority.policy.as_ref(), PERMISSION, &params)?;
            schedule::verify(db, &authority, &actor, &params, "schedule/run-once")?;
            let now = Utc::now();
            ensure!(now.timestamp_millis() < deadline, UNAVAILABLE);
            let target = &pinned.review.target;
            let run = db.start_scheduled_swarm(
                &target.swarm_id,
                &key,
                target.policy_revision,
                &target.definition_digest,
                &now.to_rfc3339(),
            )?;
            Ok(json!({"swarmRunId":run.id}))
        })
        .await;
    // Even an interrupted writer can have committed. Resolve against the
    // frozen receipt before reporting a refusal. Never relaunch on uncertainty.
    let outcome = if let Ok(result) = result {
        Some(result)
    } else {
        committed(host, &request)
            .await?
            .map(|id| json!({"swarmRunId":id}))
    };
    tokio::task::spawn_blocking(move || -> Result<Option<String>> {
        store.finish(*invocation, outcome.as_ref(), Utc::now().timestamp())?;
        Ok(outcome.and_then(|result| result["swarmRunId"].as_str().map(str::to_owned)))
    })
    .await?
}

/// Retry only the result of a recorded reservation, not the expired owner grant.
pub(crate) async fn recover_reports(host: Arc<Host>) {
    if host.remote_listener || !host.listen.ip().is_loopback() {
        return;
    }
    tokio::join!(recover_dispatch_reports(host.clone()), outcomes::run(host));
}

async fn recover_dispatch_reports(host: Arc<Host>) {
    let mut stop = host.stop.subscribe();
    let mut poll = tokio::time::interval(Duration::from_secs(2));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=stop.wait_for(|state|*state)=>break,
            _=poll.tick()=>{}
        }
        if recover_one(&host).await.is_err() {
            tracing::debug!("Hub Swarm receipt not yet confirmed");
        }
    }
}

async fn recover_one(host: &Arc<Host>) -> Result<()> {
    let home = host.home.clone();
    let Some(request) = tokio::task::spawn_blocking(move || {
        Store::next_swarm_report(&home, Utc::now().timestamp())
    })
    .await??
    else {
        return Ok(());
    };
    let actor = Principal {
        origin: host.policy.bind(Origin::Local)?,
        session: None,
    };
    ensure!(available(host, &actor, true), UNAVAILABLE);
    let worker = current_worker(host).await?;
    ensure!(
        request.worker == worker.id && request.origin == worker.origin,
        UNAVAILABLE
    );
    let review = binding(
        &request.target,
        &worker,
        &request.schedule,
        request.trigger.clone(),
        request.revision,
    )?;
    let scope = json!({"workspaceId":review.workspace,"swarmId":review.target.swarm_id,"targetHostId":review.target.target_host_id});
    for method in [
        "workspace.get",
        "workspace.swarm.inspect.request",
        PERMISSION,
    ] {
        actor.check(host.policy.as_ref(), method, &scope)?;
    }
    let receipt = committed(host, &request).await?;
    status::verify(&worker).await?;
    ensure!(current_worker(host).await? == worker, UNAVAILABLE);
    hub::recover(&worker, &review, request.run, receipt.as_deref()).await?;
    record(host, request, receipt).await
}
