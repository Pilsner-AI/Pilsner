//! Resolve a paired Swarm step on the machine that owns the reviewed Hub schedule.
use super::*;
use crate::wire::{hub_experiments, hub_pickup, swarm::hub_measurement};
use pilsner_domain::{
    experiment::{HubExperimentDispatch, HubExperimentSchedule},
    swarm::HubMeasurement,
};
use pilsner_hub_connector::{Registration, status::pickup};

pub(in crate::wire) struct PairedHub {
    principal: Principal,
    claim: PairedMeasurementClaim,
    pin: HubMeasurement,
    expected: String,
    managed: bool,
}

impl PairedHub {
    pub(in crate::wire) fn managed(&self) -> bool {
        self.managed
    }
    pub(in crate::wire) fn matches(&self, request: &HubExperimentDispatch) -> bool {
        self.pin.run_id == request.run_id
            && self.pin.worker_id == request.target.worker
            && self.claim.workspace_id == request.workspace
            && self.claim.experiment_id == request.target.experiment_id
            && self.pin.schedule_id == request.target.schedule_id
    }

    pub(in crate::wire) fn admit(
        &self,
        db: &mut Store,
        host: &Host,
        run: &str,
        definition: &ExperimentDefinition,
        now: &str,
    ) -> Result<(ExperimentRun, String)> {
        let access = JobAccess::from(host);
        let (current, workspace, grant, binding) =
            target(db, &access, &self.principal, &self.claim.experiment_id)?;
        let admitted = if self.managed {
            Some(super::managed::check_offer(
                db,
                &access,
                &self.claim,
                &grant,
                &binding,
                Some(&self.pin),
            )?)
        } else {
            None
        };
        ensure!(
            self.expected == run
                && current == *definition
                && workspace.id == self.claim.workspace_id
                && definition.provider_allowlist.is_empty()
                && (if let Some(offer) = &admitted {
                    offer.reserved_claim.as_ref() == Some(&self.claim)
                } else {
                    self.claim.binding == bind_schedule(&binding, run)?
                })
                && self.pin.expires_ms > Utc::now().timestamp_millis()
                && validate_claim(&self.claim, access.server_id)? > Utc::now(),
            UNAVAILABLE
        );
        let receipt = if self.managed {
            db.claim_managed_hub_measurement(
                self.claim.clone(),
                definition,
                &grant,
                now,
                Utc::now().timestamp_millis(),
                run,
            )?
        } else {
            db.claim_paired_hub_measurement(self.claim.clone(), definition, &grant, now, run)?
        };
        Ok((db.experiment_run(run)?, receipt.experiment_attempt_id))
    }
}

pub(super) async fn managed_snapshot(
    host: &Arc<Host>,
    pin: &HubMeasurement,
    experiment: &str,
) -> Result<(Registration, Arc<hub_pickup::Permit>, String)> {
    let actor = Principal {
        origin: Origin::ManagedLocal,
        session: None,
    };
    ensure!(
        host.policy.bind(Origin::Local)? == Origin::ManagedLocal
            && !host.remote_listener
            && host.listen.ip().is_loopback()
            && !*host.stop.borrow()
            && pin.revision > 0
            && !pin.run_id.is_nil()
            && pin.expires_ms > Utc::now().timestamp_millis(),
        UNAVAILABLE
    );
    let (worker, schedule) = hub_pickup::snapshot(host, &pin.schedule_id).await?;
    ensure!(
        worker.origin == pin.hub_origin
            && worker.id == pin.worker_id
            && worker.pending_workspaces.is_none()
            && worker.workspaces.contains(&pin.workspace_id)
            && schedule.spec.target
                == (pilsner_automation::Target::Experiment {
                    experiment_id: experiment.to_owned(),
                    workspace_id: pin.workspace_id.clone(),
                    target_host_id: host.server_id.clone(),
                })
            && hub_measurement::one_shot(&schedule),
        UNAVAILABLE
    );
    let snapshot = base16ct::lower::encode_string(&Sha256::digest(serde_json::to_vec(&(
        "pilsner:managed-hub-schedule:v1",
        &worker.origin,
        worker.id,
        worker.grant_revision,
        &schedule.id,
        &schedule.spec,
        schedule.created_at,
        schedule.max_runs,
        schedule.expires_at,
    ))?));
    let permit = hub_pickup::Permit::managed_review(host, &actor, &worker, &schedule).await?;
    Ok((worker, permit, snapshot))
}

async fn approved(
    host: &Arc<Host>,
    pin: &HubMeasurement,
    experiment: &str,
) -> Result<(Registration, Arc<hub_pickup::Permit>, HubExperimentSchedule)> {
    let actor = Principal {
        origin: Origin::Local,
        session: None,
    };
    ensure!(
        host.policy.bind(Origin::Local)? == Origin::Local
            && hub_pickup::available(host, &actor, true)
            && !pin.run_id.is_nil()
            && pin.revision > 0
            && pin.expires_ms > Utc::now().timestamp_millis(),
        UNAVAILABLE
    );
    let expected = HubExperimentSchedule {
        worker: pin.worker_id,
        schedule_id: pin.schedule_id.clone(),
        experiment_id: experiment.into(),
        target_host_id: host.server_id.clone(),
    };
    ensure!(expected.valid(), UNAVAILABLE);
    let permit = host.hub_pickups.paired_permit(&pin.schedule_id)?;
    let (worker, schedule) = hub_pickup::snapshot(host, &pin.schedule_id).await?;
    ensure!(
        worker.origin == pin.hub_origin
            && worker.id == pin.worker_id
            && worker.pending_workspaces.is_none()
            && worker.workspaces.contains(&pin.workspace_id)
            && permit.permits_paired(&worker, &schedule)
            && hub_measurement::one_shot(&schedule)
            && schedule.spec.target
                == (pilsner_automation::Target::Experiment {
                    experiment_id: experiment.into(),
                    workspace_id: pin.workspace_id.clone(),
                    target_host_id: host.server_id.clone(),
                }),
        UNAVAILABLE
    );
    let scope = schedule.spec.request().1;
    let owner = host.clone();
    host.db
        .call(move |db| {
            actor.check(owner.policy.as_ref(), "schedule/inspect", &scope)?;
            authorize_schedule(db, &owner, &actor, &scope)?;
            authorize_hub_schedule(owner.policy.as_ref(), &actor, &scope)
        })
        .await?;
    drop(permit.admitting()?);
    Ok((worker, permit, expected))
}

pub(super) async fn request(
    host: &Arc<Host>,
    principal: &Principal,
    request: &Value,
    managed: bool,
) -> Result<Value> {
    let mut data = request.as_object().cloned().context(UNAVAILABLE)?;
    let action = data.remove("action").context(UNAVAILABLE)?;
    let action = action.as_str().context(UNAVAILABLE)?;
    let pin: HubMeasurement =
        serde_json::from_value(data.remove("hubMeasurement").context(UNAVAILABLE)?)?;
    let experiment = request["experimentId"]
        .as_str()
        .context(UNAVAILABLE)?
        .to_owned();
    ensure!(
        request["workspaceId"] == pin.workspace_id
            && !host.remote_listener
            && host.policy.bind(Origin::Local)?
                == if managed {
                    Origin::ManagedLocal
                } else {
                    Origin::Local
                },
        UNAVAILABLE
    );
    let expected = hub_measurement::scheduled_id(&pin, &experiment, &host.server_id)?;
    let remote = principal.clone();
    let owner = host.clone();
    if action == "hubReview" {
        if managed {
            let source = data
                .remove("sourceHostId")
                .and_then(|v| v.as_str().map(str::to_owned))
                .context(UNAVAILABLE)?;
            ensure!(data.len() == 2, UNAVAILABLE);
            let (_, _, snapshot) = managed_snapshot(host, &pin, &experiment).await?;
            return host.db.call(move |db| {
                let access = JobAccess::from(owner.as_ref());
                let (def, ws, grant, binding) = target(db, &access, &remote, &experiment)?;
                let key = access.policy.managed_owner_key()?.context(UNAVAILABLE)?;
                ensure!(ws.id == pin.workspace_id && def.provider_allowlist.is_empty()
                    && !db.experiment_has_active_run(&experiment)? && !def.title.chars().any(char::is_control), UNAVAILABLE);
                let mut candidates = db.research_owner_offers(&key, &ws.id, &def.id, Utc::now().timestamp_millis(), true)?
                    .into_iter().filter(|(offer, admitted)| !admitted && offer.reserved_claim.is_none()
                        && offer.hub_pin.as_ref() == Some(&pin) && offer.hub_snapshot.as_ref() == Some(&snapshot)
                        && grant.subject_id == offer.device_id && offer.source_host_id == source
                        && offer.target_binding == binding && super::managed::permits(&access, offer).is_ok());
                let (offer, _) = candidates.next().context(UNAVAILABLE)?;
                ensure!(candidates.next().is_none(), UNAVAILABLE);
                Ok(json!({"items":[{"workspaceId":ws.id,"experimentId":def.id,"title":def.title,
                    "baselineCommit":def.baseline_commit,"binding":offer.binding}]}))
            }).await;
        }
        ensure!(data.len() == 2, UNAVAILABLE);
        let (_, permit, _) = approved(host, &pin, &experiment).await?;
        return host.db.call(move |db| {
            let (def, ws, _, binding) = target(db, &JobAccess::from(owner.as_ref()), &remote, &experiment)?;
            ensure!(ws.id == pin.workspace_id && def.provider_allowlist.is_empty()
                && !db.experiment_has_active_run(&experiment)? && !def.title.chars().any(char::is_control),
                UNAVAILABLE);
            drop(permit.admitting()?);
            Ok(json!({"items":[{"workspaceId":ws.id,"experimentId":def.id,"title":def.title,
                "baselineCommit":def.baseline_commit,"binding":bind_schedule(&binding, &expected)?}]}))
        }).await;
    }
    ensure!(
        matches!(action, "launch" | "status" | "cancel"),
        UNAVAILABLE
    );
    let claim: PairedMeasurementClaim = serde_json::from_value(Value::Object(data))?;
    let deadline = validate_claim(&claim, &host.server_id)?;
    let cancel = action == "cancel";
    let launch = action == "launch";
    let saved = claim.clone();
    let id = expected.clone();
    let offered_pin = pin.clone();
    let existing = host
        .db
        .call(move |db| {
            let now = Utc::now();
            ensure!(deadline <= now + chrono::Duration::days(7), UNAVAILABLE);
            let (def, ws, grant, binding) = target(
                db,
                &JobAccess::from(owner.as_ref()),
                &remote,
                &saved.experiment_id,
            )?;
            ensure!(
                ws.id == saved.workspace_id && def.provider_allowlist.is_empty(),
                UNAVAILABLE
            );
            let offered = if managed {
                Some(super::managed::check_offer(
                    db,
                    &JobAccess::from(owner.as_ref()),
                    &saved,
                    &grant,
                    &binding,
                    Some(&offered_pin),
                )?)
            } else {
                ensure!(saved.binding == bind_schedule(&binding, &id)?, UNAVAILABLE);
                None
            };
            if let Some(receipt) = db.paired_measurement_receipt(&saved)? {
                ensure!(receipt.experiment_run_id == id, UNAVAILABLE);
                check_receipt(&receipt, &saved, &grant)?;
                if cancel {
                    let run = db.experiment_run(&id)?;
                    if matches!(
                        run.status,
                        ExperimentRunStatus::Running
                            | ExperimentRunStatus::Evaluating
                            | ExperimentRunStatus::Paused
                    ) {
                        db.control_experiment(&id, run.revision, "cancel", &now.to_rfc3339())?;
                    }
                }
                return result(db, &def, &receipt).map(Some);
            }
            if db.paired_measurement_canceled(
                &saved,
                &grant.subject_id,
                deadline.timestamp_millis(),
            )? {
                return Ok(Some(reply(&saved, None, "canceled", None)));
            }
            if let Some(offer) = &offered
                && let Some(prior) = &offer.reserved_claim
            {
                ensure!(prior == &saved, UNAVAILABLE);
                if !cancel {
                    return Ok(Some(reply(&saved, None, "unconfirmed", None)));
                }
            }
            if !launch {
                if cancel && deadline > now {
                    db.cancel_unclaimed_paired_measurement(
                        &saved,
                        &grant.subject_id,
                        now.timestamp_millis(),
                        deadline.timestamp_millis(),
                    )?;
                    return Ok(Some(reply(&saved, None, "canceled", None)));
                }
                return Ok(Some(reply(&saved, None, "missing", None)));
            }
            ensure!(
                deadline > now && !db.experiment_has_active_run(&def.id)?,
                UNAVAILABLE
            );
            Ok(None)
        })
        .await?;
    if let Some(response) = existing {
        return Ok(response);
    }
    let (worker, permit, target) = if managed {
        let (worker, permit, snapshot) = managed_snapshot(host, &pin, &experiment).await?;
        let saved = claim.clone();
        let offered_pin = pin.clone();
        let server = host.clone();
        let caller = principal.clone();
        host.db
            .call(move |db| {
                let access = JobAccess::from(server.as_ref());
                let (_, _, grant, binding) = target(db, &access, &caller, &saved.experiment_id)?;
                let current = super::managed::check_offer(
                    db,
                    &access,
                    &saved,
                    &grant,
                    &binding,
                    Some(&offered_pin),
                )?;
                ensure!(
                    current.hub_snapshot.as_ref() == Some(&snapshot)
                        && !*server.stop.borrow()
                        && deadline > Utc::now()
                        && !db.experiment_has_active_run(&saved.experiment_id)?,
                    UNAVAILABLE
                );
                db.reserve_managed_hub_claim(
                    &saved,
                    &grant.subject_id,
                    Utc::now().timestamp_millis(),
                )
            })
            .await?;
        let target = HubExperimentSchedule {
            worker: pin.worker_id,
            schedule_id: pin.schedule_id.clone(),
            experiment_id: experiment.clone(),
            target_host_id: host.server_id.clone(),
        };
        (worker, permit, target)
    } else {
        approved(host, &pin, &experiment).await?
    };
    pilsner_hub_connector::status::verify(&worker).await?;
    drop(permit.admitting()?);
    ensure!(deadline > Utc::now() && !*host.stop.borrow(), UNAVAILABLE);
    let job = match pickup::claim_swarm(&worker, &pin, &target, &claim.attempt_id).await {
        Ok(job) => job,
        Err(_) if managed => return Ok(reply(&claim, None, "unconfirmed", None)),
        Err(error) => return Err(error),
    };
    let paired = PairedHub {
        principal: principal.clone(),
        claim: claim.clone(),
        pin,
        expected: expected.clone(),
        managed,
    };
    let admitted =
        hub_experiments::admit_reviewed(host.clone(), &job, Some(permit), None, Some(paired)).await;
    if admitted.is_ok_and(|r| r["experimentRunId"] == expected) {
        if pickup::report(&worker, &job, Some(&expected))
            .await
            .is_err()
        {
            tracing::warn!("Hub did not confirm the paired Research launch receipt");
        }
        return Ok(reply(&claim, Some(&expected), "running", None));
    }
    let _ = pickup::report(&worker, &job, None).await;
    if managed {
        return Ok(reply(&claim, None, "unconfirmed", None));
    }
    anyhow::bail!(UNAVAILABLE)
}
