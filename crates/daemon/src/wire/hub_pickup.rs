//! Volatile, host-owned pickup of a single reviewed experiment schedule.
//! No worker credentials, prompts, or arbitrary job inputs are exposed to clients.
use super::{Host, Origin, experiments, hub_experiments, hub_status, pairing, session_frame};
use crate::access::Principal;
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use pilsner_automation::{Schedule, Spec, Store, Target};
use pilsner_domain::experiment::{HubExperimentDispatch, HubExperimentSchedule};
use pilsner_hub_connector::{Registration, load, status};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(90);
const UNAVAILABLE: &str = "Hub schedule unavailable";

pub(super) fn available(host: &Host, actor: &Principal, owner: bool) -> bool {
    owner
        && !host.remote_listener
        && matches!(actor.origin, Origin::Local | Origin::ManagedLocal)
        && hub_status::authorized(host, actor, owner)
}

#[derive(PartialEq, Eq)]
struct Scope {
    worker: Registration,
    id: String,
    spec: Spec,
    created_at: i64,
    max_runs: Option<u32>,
    expires_at: Option<i64>,
}

impl Scope {
    fn matches(&self, worker: &Registration, schedule: &Schedule) -> bool {
        &self.worker == worker
            && self.id == schedule.id
            && self.spec == schedule.spec
            && self.created_at == schedule.created_at
            && self.max_runs == schedule.max_runs
            && self.expires_at == schedule.expires_at
    }

    fn target(&self) -> Result<(&str, &str, &str)> {
        let Target::Experiment {
            experiment_id,
            workspace_id,
            target_host_id,
        } = &self.spec.target
        else {
            anyhow::bail!(UNAVAILABLE);
        };
        Ok((experiment_id, workspace_id, target_host_id))
    }
}

pub(super) struct Permit {
    scope: Arc<Scope>,
    paired: bool,
    live: Mutex<bool>,
}

impl Permit {
    pub(super) async fn managed_review(
        host: &Arc<Host>,
        actor: &Principal,
        worker: &Registration,
        schedule: &Schedule,
    ) -> Result<Arc<Self>> {
        ensure!(
            actor.origin == Origin::ManagedLocal && available(host, actor, true),
            UNAVAILABLE
        );
        authorize(host, actor, &schedule.spec).await?;
        Ok(Arc::new(Self {
            scope: Arc::new(Scope {
                worker: worker.clone(),
                id: schedule.id.clone(),
                spec: schedule.spec.clone(),
                created_at: schedule.created_at,
                max_runs: schedule.max_runs,
                expires_at: schedule.expires_at,
            }),
            paired: true,
            live: Mutex::new(true),
        }))
    }
    pub(super) fn permits_paired(&self, worker: &Registration, schedule: &Schedule) -> bool {
        self.paired && self.scope.matches(worker, schedule)
    }

    pub(super) fn matches(&self, worker: &Registration, claim: &HubExperimentDispatch) -> bool {
        self.scope.worker == *worker
            && self.scope.id == claim.target.schedule_id
            && self.scope.target().is_ok_and(|(id, ws, host)| {
                id == claim.target.experiment_id
                    && ws == claim.workspace
                    && host == claim.target.target_host_id
            })
    }
    pub(super) fn matches_schedule(&self, schedule: &Schedule) -> bool {
        self.scope.matches(&self.scope.worker, schedule)
    }
    pub(super) fn admitting(&self) -> Result<MutexGuard<'_, bool>> {
        let active = self.live.lock().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        ensure!(*active, UNAVAILABLE);
        Ok(active)
    }
    fn close(&self) {
        if let Ok(mut active) = self.live.lock() {
            *active = false;
        }
    }
}

struct Entry {
    permit: Arc<Permit>,
    health: &'static str,
    last_poll: Option<i64>,
    last_run: Option<String>,
}

#[derive(Default)]
pub(crate) struct Pickups(Mutex<HashMap<String, Entry>>);

impl Pickups {
    pub(super) fn paired_permit(&self, id: &str) -> Result<Arc<Permit>> {
        let map = self.0.lock().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        let permit = &map.get(id).context(UNAVAILABLE)?.permit;
        ensure!(permit.paired, UNAVAILABLE);
        drop(permit.admitting()?);
        Ok(permit.clone())
    }

    pub(super) fn stop(&self, schedule_id: &str) {
        if let Ok(mut map) = self.0.lock()
            && let Some(entry) = map.remove(schedule_id)
        {
            entry.permit.close();
        }
    }
}

#[derive(Default)]
pub(super) struct Review {
    observed: Option<Observation>,
    used: HashSet<String>,
}

struct Observation {
    request: String,
    at: Instant,
    scope: Arc<Scope>,
    permit: Option<Arc<Permit>>,
    version: i64,
    count: u32,
    runnable: bool,
}

async fn authorize(host: &Arc<Host>, actor: &Principal, spec: &Spec) -> Result<()> {
    let (_, args) = spec.request();
    let actor = actor.clone();
    let authority = host.clone();
    host.db
        .call(move |db| {
            actor.check(authority.policy.as_ref(), "schedule/inspect", &args)?;
            experiments::authorize_schedule(db, &authority, &actor, &args)?;
            experiments::authorize_hub_schedule(authority.policy.as_ref(), &actor, &args)
        })
        .await
}

pub(super) async fn snapshot(host: &Host, id: &str) -> Result<(Registration, Schedule)> {
    let home = host.home.clone();
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        let worker = load(&home)?.context(UNAVAILABLE)?;
        let schedule = Store::open(&home)?.get(&id)?;
        ensure!(
            matches!(&schedule.spec.target,Target::Experiment{workspace_id,..}
            if worker.workspaces.contains(workspace_id)),
            UNAVAILABLE
        );
        Ok((worker, schedule))
    })
    .await?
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
        let id = &m["requestId"];
        let result = self.perform(host, actor, owner, m, len).await;
        session_frame(
            &format!("{kind}/response"),
            result.unwrap_or_else(|_| {
                json!({
                    "requestId":if pairing::valid_id(id){id}else{&Value::Null},"error":"unavailable"
                })
            }),
        )
    }

    async fn perform(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        owner: bool,
        m: &Value,
        len: usize,
    ) -> Result<Value> {
        // Consume the review even if a stale or malformed mutation is rejected.
        let previous = self.observed.take();
        let changing = m["type"] == "schedule/hub-set";
        let paired = m.get("allowPairedTransfers").is_some();
        if paired {
            ensure!(
                changing
                    && m["enabled"] == true
                    && m["allowPairedTransfers"] == true
                    && actor.origin == Origin::Local,
                UNAVAILABLE
            );
        }
        let expected_fields = if changing { 5 + usize::from(paired) } else { 3 };
        let id = &m["requestId"];
        ensure!(
            len <= 4096
                && pairing::valid_id(id)
                && m.as_object()
                    .is_some_and(|fields| fields.len() == expected_fields)
                && available(host, actor, owner),
            UNAVAILABLE
        );
        let request = id.as_str().context(UNAVAILABLE)?;
        let schedule_id = m["scheduleId"]
            .as_str()
            .filter(|id| HubExperimentSchedule::valid_schedule_id(id))
            .context(UNAVAILABLE)?;
        let change = if changing {
            let enable = m["enabled"].as_bool().context(UNAVAILABLE)?;
            let seen = previous.context(UNAVAILABLE)?;
            ensure!(
                m["reviewedRequestId"] == seen.request
                    && seen.scope.id == schedule_id
                    && seen.request != request
                    && seen.at.elapsed() < TTL
                    && enable == seen.permit.is_none(),
                UNAVAILABLE
            );
            Some((enable, seen))
        } else {
            ensure!(
                self.used.len() < 512 && self.used.insert(request.to_owned()),
                UNAVAILABLE
            );
            None
        };

        let (worker, schedule) = snapshot(host, schedule_id).await?;
        if paired {
            ensure!(
                super::swarm::hub_measurement::one_shot(&schedule),
                UNAVAILABLE
            );
        }
        authorize(host, actor, &schedule.spec).await?;
        ensure!(available(host, actor, owner), UNAVAILABLE);
        let runnable = schedule.enabled
            && !schedule.completed(Utc::now().timestamp())
            && schedule
                .max_runs
                .is_some_and(|count| (1..=32).contains(&count))
            && schedule.expires_at.is_some();
        let scope = Arc::new(Scope {
            worker,
            id: schedule.id,
            spec: schedule.spec,
            created_at: schedule.created_at,
            max_runs: schedule.max_runs,
            expires_at: schedule.expires_at,
        });
        let mut map = host
            .hub_pickups
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        if map
            .get(schedule_id)
            .is_some_and(|entry| entry.permit.scope != scope || !runnable)
            && let Some(entry) = map.remove(schedule_id)
        {
            entry.permit.close();
        }
        if let Some((enable, reviewed)) = change {
            ensure!(
                reviewed.scope == scope && reviewed.at.elapsed() < TTL,
                UNAVAILABLE
            );
            if enable {
                ensure!(
                    runnable
                        && reviewed.runnable
                        && reviewed.version == schedule.updated_at
                        && reviewed.count == schedule.run_count
                        && !map.contains_key(schedule_id)
                        && map.len() < 16,
                    UNAVAILABLE
                );
                let permit = Arc::new(Permit {
                    scope: scope.clone(),
                    paired,
                    live: Mutex::new(true),
                });
                map.insert(
                    scope.id.clone(),
                    Entry {
                        permit: permit.clone(),
                        health: "starting",
                        last_poll: None,
                        last_run: None,
                    },
                );
                tokio::spawn(run(host.clone(), actor.clone(), permit));
            } else {
                // New activity must not prevent stopping the same reviewed worker.
                let active = map.get(schedule_id).context(UNAVAILABLE)?;
                ensure!(
                    reviewed
                        .permit
                        .is_some_and(|p| Arc::ptr_eq(&p, &active.permit)),
                    UNAVAILABLE
                );
                active.permit.close();
                map.remove(schedule_id);
            }
        }
        let current = map.get(schedule_id);
        let (experiment, workspace, target) = scope.target()?;
        let expires = Utc::now().timestamp() + TTL.as_secs() as i64;
        let mut response = json!({
            "requestId": id, "scheduleId": schedule_id, "workspaceId": workspace,
            "experimentId": experiment, "targetHostId": target, "workerId": scope.worker.id,
            "hubOrigin": scope.worker.origin, "enabled": current.is_some(),
            "health": current.map_or("disabled", |e| e.health), "reviewExpiresAt": expires
        });
        if let Some(entry) = current {
            if entry.permit.paired {
                response["allowPairedTransfers"] = json!(true);
            }
            if let Some(at) = entry.last_poll {
                response["lastPollAt"] = json!(at);
            }
            if let Some(run) = &entry.last_run {
                response["lastRunId"] = json!(run);
            }
        }
        if !changing {
            self.observed = Some(Observation {
                request: request.into(),
                at: Instant::now(),
                scope,
                runnable,
                permit: current.map(|entry| entry.permit.clone()),
                version: schedule.updated_at,
                count: schedule.run_count,
            });
        }
        Ok(response)
    }
}

async fn poll(host: &Arc<Host>, permit: &Arc<Permit>) -> Result<Option<String>> {
    let worker = &permit.scope.worker;
    status::verify(worker).await?;
    drop(permit.admitting()?);
    let Some(job) = status::pickup::claim(worker, &permit.scope.id).await? else {
        return Ok(None);
    };
    let receipt = match hub_experiments::admit(host.clone(), &job, Some(permit.clone())).await {
        Ok(receipt) => Some(receipt),
        Err(axum::http::StatusCode::FORBIDDEN | axum::http::StatusCode::CONFLICT) => None,
        Err(_) => anyhow::bail!(UNAVAILABLE),
    };
    let (current, _) = snapshot(host, &permit.scope.id).await?;
    ensure!(&current == worker, UNAVAILABLE);
    let experiment = receipt
        .as_ref()
        .map(|r| r["experimentRunId"].as_str().context(UNAVAILABLE))
        .transpose()?;
    status::pickup::report(worker, &job, experiment).await?;
    Ok(Some(job.run_id.to_string()))
}

async fn run(host: Arc<Host>, actor: Principal, permit: Arc<Permit>) {
    let id = &permit.scope.id;
    let mut stop = host.stop.subscribe();
    let mut errors = 0u32;
    loop {
        if *stop.borrow() || permit.admitting().is_err() || !available(&host, &actor, true) {
            break;
        }
        let Ok((worker, schedule)) = snapshot(&host, id).await else {
            break;
        };
        if !permit.scope.matches(&worker, &schedule)
            || !schedule.enabled
            || schedule.completed(Utc::now().timestamp())
            || authorize(&host, &actor, &schedule.spec).await.is_err()
        {
            break;
        }
        let result = poll(&host, &permit).await;
        if let Ok(mut map) = host.hub_pickups.0.lock() {
            let Some(entry) = map
                .get_mut(id)
                .filter(|entry| Arc::ptr_eq(&entry.permit, &permit))
            else {
                break;
            };
            entry.last_poll = Some(Utc::now().timestamp());
            match result {
                Ok(run) => {
                    entry.health = "ready";
                    errors = 0;
                    if run.is_some() {
                        entry.last_run = run;
                    }
                }
                Err(_) => {
                    entry.health = "unavailable";
                    errors = (errors + 1).min(4);
                }
            }
        }
        tokio::select! {
            _=stop.wait_for(|stop|*stop)=>break,
            _=tokio::time::sleep(Duration::from_secs(3<<errors))=>{}
        }
    }
    permit.close();
    if let Ok(mut map) = host.hub_pickups.0.lock()
        && map.get(id).is_some_and(|e| Arc::ptr_eq(&e.permit, &permit))
    {
        map.remove(id);
    }
}
