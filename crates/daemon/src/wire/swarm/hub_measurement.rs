//! A reviewed Hub offer grants one attempt on the registered local host.
//! A Hub acceptance receipt is never the outcome of the measurement.
use super::super::hub_pickup;
use super::{Authority, Store, SwarmDispatch, SwarmNode, Utc, experiments, json};
use anyhow::{Context, Result, ensure};
use pilsner_automation::{Schedule, Target};
use pilsner_domain::experiment::{HubExperimentDispatch, HubExperimentSchedule};
use pilsner_hub_connector::Registration;

const UNAVAILABLE: &str = "Check the Hub offer, registered worker and one-use Research schedule.";

pub(in crate::wire) fn one_shot(schedule: &Schedule) -> bool {
    schedule.enabled
        && schedule.max_runs == Some(1)
        && schedule.run_count == 0
        && schedule.expires_at.is_some()
        && !schedule.completed(Utc::now().timestamp())
}

pub(super) fn authorize(
    db: &Store,
    auth: &Authority,
    workspace: &str,
    node: &SwarmNode,
) -> Result<()> {
    node.validate_hub_measurement()?;
    let pin = node.hub_measurement.as_ref().context(UNAVAILABLE)?;
    let host = &auth.host;
    if node.is_paired_hub_measurement() {
        ensure!(
            super::measurement::measurement_owner(auth, node)
                && node.host_id.as_ref().is_some_and(|h| h != &host.server_id)
                && pin.expires_ms > Utc::now().timestamp_millis()
                && pilsner_hub_connector::origin(&pin.hub_origin)? == pin.hub_origin,
            UNAVAILABLE
        );
        return Ok(());
    }
    ensure!(
        hub_pickup::available(host, &auth.principal, auth.caps.local_owner)
            && pin.expires_ms > Utc::now().timestamp_millis()
            && pin.workspace_id == workspace
            && node.host_id.as_deref() == Some(&host.server_id)
            && pilsner_hub_connector::origin(&pin.hub_origin)? == pin.hub_origin,
        UNAVAILABLE
    );
    let scope = json!({"workspaceId":workspace,"experimentId":node.experiment_id,"targetHostId":host.server_id});
    let (definition, _) = experiments::authorize_schedule(db, host, &auth.principal, &scope)?;
    ensure!(
        definition.owner_id == "local-owner" && definition.sweep.is_none(),
        UNAVAILABLE
    );
    experiments::authorize_hub_schedule(host.policy.as_ref(), &auth.principal, &scope)
}

pub(super) fn ready(db: &Store, auth: &Authority, workspace: &str, node: &SwarmNode) -> Result<()> {
    authorize(db, auth, workspace, node)?;
    if node.is_paired_hub_measurement() {
        return Ok(());
    }
    ensure!(
        !db.experiment_has_active_run(node.experiment_id.as_deref().context(UNAVAILABLE)?)?,
        "Finish the existing Research measurement before dispatching this Hub offer."
    );
    Ok(())
}

pub(in crate::wire) struct Binding {
    authority: Authority,
    task: SwarmDispatch,
    worker: String,
    expected_run: String,
}

impl Binding {
    pub(super) fn new(
        authority: Authority,
        task: SwarmDispatch,
        worker: String,
        expected_run: String,
    ) -> Self {
        Self {
            authority,
            task,
            worker,
            expected_run,
        }
    }

    pub(in crate::wire) fn matches(
        &self,
        registration: &Registration,
        job: &HubExperimentDispatch,
    ) -> bool {
        self.task
            .node
            .hub_measurement
            .as_ref()
            .is_some_and(|offer| {
                job.run_id == offer.run_id
                    && offer.hub_origin == registration.origin
                    && registration.id == offer.worker_id
                    && job.target.worker == offer.worker_id
                    && registration.pending_workspaces.is_none()
                    && job.workspace == offer.workspace_id
                    && job.target.schedule_id == offer.schedule_id
                    && Some(&job.target.experiment_id) == self.task.node.experiment_id.as_ref()
                    && Some(&job.target.target_host_id) == self.task.node.host_id.as_ref()
            })
    }

    pub(in crate::wire) fn bind(&self, db: &mut Store, run: &str, now: &str) -> Result<()> {
        let task = &self.task;
        let claim =
            db.validate_swarm_dispatch(&task.attempt.id, task.policy_revision, &self.worker, now)?;
        ensure!(run == self.expected_run && &claim == task, UNAVAILABLE);
        authorize(db, &self.authority, &task.workspace_id, &task.node)?;
        let scope = json!({"type":"workspace.swarm.node.request","runId":task.attempt.run_id,
            "nodeId":task.node.id, "attemptId":task.attempt.id, "expectedPolicyRevision":task.policy_revision,
            "operation":{"action":"dispatch"}});
        ensure!(
            self.authority
                .authorize(db, &task.workspace_id, &scope)?
                .role
                .can_edit(),
            UNAVAILABLE
        );
        db.bind_swarm_hub_measurement(task, &self.worker, run, now)
    }
}

pub(in crate::wire) fn scheduled_id(
    pin: &pilsner_domain::swarm::HubMeasurement,
    experiment: &str,
    host: &str,
) -> Result<String> {
    let target = Target::Experiment {
        experiment_id: experiment.to_owned(),
        workspace_id: pin.workspace_id.clone(),
        target_host_id: host.to_owned(),
    };
    let key = pilsner_automation::hub_experiment_key(
        &pin.hub_origin,
        pin.worker_id,
        pin.run_id,
        &pin.schedule_id,
        &target,
    )?;
    Ok(pilsner_automation::scheduled_experiment_run_id(&key))
}

pub(super) async fn prepare(
    auth: &Authority,
    task: &SwarmDispatch,
) -> Result<(Registration, HubExperimentSchedule, String)> {
    let pin = task.node.hub_measurement.clone().context(UNAVAILABLE)?;
    let target = HubExperimentSchedule {
        worker: pin.worker_id,
        schedule_id: pin.schedule_id.clone(),
        experiment_id: task.node.experiment_id.clone().context(UNAVAILABLE)?,
        target_host_id: auth.host.server_id.clone(),
    };
    let home = auth.host.home.clone();
    let requested = target.clone();
    let expected_run = scheduled_id(&pin, &target.experiment_id, &target.target_host_id)?;
    let worker = tokio::task::spawn_blocking(move || -> Result<_> {
        let worker = pilsner_hub_connector::load(&home)?.context(UNAVAILABLE)?;
        let schedule = pilsner_automation::Store::open(&home)?.get(&pin.schedule_id)?;
        let expected = Target::Experiment {
            experiment_id: requested.experiment_id,
            workspace_id: pin.workspace_id.clone(),
            target_host_id: requested.target_host_id,
        };
        ensure!(
            worker.id == pin.worker_id
                && worker.origin == pin.hub_origin
                && worker.pending_workspaces.is_none()
                && worker.workspaces.contains(&pin.workspace_id)
                && one_shot(&schedule)
                && schedule.spec.target == expected,
            UNAVAILABLE
        );
        Ok(worker)
    })
    .await??;
    pilsner_hub_connector::status::verify(&worker).await?;
    Ok((worker, target, expected_run))
}
