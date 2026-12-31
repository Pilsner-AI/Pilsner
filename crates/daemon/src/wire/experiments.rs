use super::{
    Host, RequestCapabilities,
    access::{AccessPolicy, Origin, Principal},
    collaboration_actor_id, json,
    pairing::Issuer,
};
use crate::experiment_evaluator::{bun_available, script_command};
use anyhow::{Context, Result, ensure};
use pilsner_domain::experiment::{ExperimentDefinition, ExperimentRun, ExperimentRunStatus};
use pilsner_storage::Store;
use std::{sync::Arc, time::Duration};

mod paired_measurement;
#[cfg(unix)]
pub(super) use paired_measurement::hub::PairedHub;
#[cfg(unix)]
pub(crate) use paired_measurement::managed_hub_research;
pub(super) use paired_measurement::{
    authorize_destination_reviewer, check_paired_measurement_decision, research_runs,
};
pub(crate) use paired_measurement::{manage_research_offer, paired_measurement};

const AUTHORIZATION_CHANGED: &str = "Experiment authorization or revision changed";

pub(crate) fn schedule_owner(h: &Host, actor: &Principal) -> bool {
    !h.remote_listener
        && actor.session.is_none()
        && matches!(
            actor.origin,
            Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
        )
}

pub(crate) fn authorize_schedule(
    db: &pilsner_storage::Store,
    h: &Host,
    actor: &Principal,
    args: &serde_json::Value,
) -> Result<(ExperimentDefinition, pilsner_domain::Workspace)> {
    ensure!(
        schedule_owner(h, actor),
        "experiment scheduling requires the authenticated local owner"
    );
    let id = args["experimentId"]
        .as_str()
        .context("missing experiment ID")?;
    let definition = db.experiment(id)?;
    ensure!(
        args["workspaceId"] == definition.workspace_id
            && args["targetHostId"] == h.server_id
            && definition.target_host_id.as_deref() == Some(h.server_id.as_str())
            && definition.topology == pilsner_domain::experiment::ExperimentHostTarget::Local,
        "scheduled experiment target does not match its recorded workspace and host"
    );
    let workspace = db.workspace(&definition.workspace_id)?;
    ensure!(!workspace.archived, "experiment workspace is archived");
    ensure!(
        definition.evaluator.command == "pilsner:source-bytes"
            && definition.budget.provider_budget_cents == 0,
        "scheduled experiments require the built-in evaluator with no provider budget"
    );
    validate_adapter(&definition)?;
    actor.check(
        h.policy.as_ref(),
        "workspace.get",
        &json!({"id":workspace.id,"workspaceId":workspace.id,
        "projectId":workspace.project_id,"cwd":workspace.cwd}),
    )?;
    let scope = json!({"type":"workspace.experiment.control.request","action":"launch","workspaceId":workspace.id,
        "experimentId":definition.id,"targetHostId":h.server_id,"evaluator":definition.evaluator.command});
    actor.check(
        h.policy.as_ref(),
        "workspace.experiment.control.request",
        &scope,
    )?;
    Ok((definition, workspace))
}

pub(crate) async fn launch_schedule(
    h: &Arc<Host>,
    actor: &Principal,
    args: serde_json::Value,
    key: &str,
    expires: Option<i64>,
) -> Result<serde_json::Value> {
    launch_reserved(h, actor, args, key, expires, None).await
}

pub(super) fn authorize_hub_schedule(
    policy: &dyn AccessPolicy,
    principal: &Principal,
    scope: &serde_json::Value,
) -> Result<()> {
    for method in [
        "experiment.hub.dispatch",
        "experiment.schedule.dispatch",
        "schedule/run-once",
    ] {
        principal.check(policy, method, scope)?;
    }
    Ok(())
}

pub(super) struct HubDispatch {
    pub replay_only: bool,
    pub lease_expires_ms: i64,
    #[cfg(unix)]
    pub pickup: Option<Arc<super::hub_pickup::Permit>>,
    #[cfg(unix)]
    pub swarm: Option<super::swarm::hub_measurement::Binding>,
    #[cfg(unix)]
    pub paired: Option<PairedHub>,
}

pub(super) async fn launch_reserved(
    h: &Arc<Host>,
    actor: &Principal,
    args: serde_json::Value,
    key: &str,
    expires: Option<i64>,
    hub: Option<HubDispatch>,
) -> Result<serde_json::Value> {
    let id = pilsner_automation::scheduled_experiment_run_id(key);
    let host = Arc::clone(h);
    let actor = actor.clone();
    let runtime = tokio::runtime::Handle::current();
    h.db.call(move |db| {
        let (definition, workspace) = authorize_schedule(db, &host, &actor, &args)?;
        #[cfg(unix)]
        let _live = hub
            .as_ref()
            .and_then(|h| h.pickup.as_ref())
            .map(|p| p.admitting())
            .transpose()?;
        if let Some(hub) = &hub {
            authorize_hub_schedule(host.policy.as_ref(), &actor, &args)?;
            ensure!(
                hub.lease_expires_ms > chrono::Utc::now().timestamp_millis(),
                "Hub experiment lease has expired"
            );
        } else {
            actor.check(host.policy.as_ref(), "schedule/run-once", &args)?;
        }
        if let Ok(previous) = db.experiment_run(&id) {
            #[cfg(unix)]
            ensure!(
                hub.as_ref()
                    .is_none_or(|h| h.swarm.is_none() && h.paired.is_none()),
                "a Swarm cannot adopt a prior measurement"
            );
            ensure!(
                previous.experiment_id == definition.id,
                "scheduled receipt belongs to another experiment"
            );
            return Ok(json!({"experimentRunId":previous.id}));
        }
        ensure!(
            hub.as_ref().is_none_or(|hub| !hub.replay_only),
            "Hub experiment invocation has no confirmed host receipt"
        );
        ensure!(!*host.stop.borrow(), "host is shutting down");
        let now = chrono::Utc::now();
        ensure!(
            expires.is_none_or(|end| end > now.timestamp()),
            "experiment schedule has expired"
        );
        let slot = Arc::clone(&host.experiment_slots)
            .try_acquire_owned()
            .context("all experiment slots are busy")?;
        let now = now.to_rfc3339();
        #[cfg(unix)]
        if let Some(binding) = hub.as_ref().and_then(|dispatch| dispatch.swarm.as_ref()) {
            binding.bind(db, &id, &now)?;
        }
        let local = |db: &mut Store| -> Result<_> {
            let (run, attempt) = db.launch_local_experiment(
                &definition.id,
                &id,
                &pilsner_domain::id("expattempt"),
                &now,
            )?;
            let run = db
                .claim_experiment_attempt(&run, &attempt.id)?
                .context("scheduled experiment attempt changed")?;
            Ok((run, attempt.id))
        };
        #[cfg(unix)]
        let (run, attempt) = if let Some(pair) = hub.as_ref().and_then(|h| h.paired.as_ref()) {
            ensure!(
                actor.origin
                    == if pair.managed() {
                        Origin::ManagedLocal
                    } else {
                        Origin::Local
                    },
                AUTHORIZATION_CHANGED
            );
            pair.admit(db, &host, &id, &definition, &now)?
        } else {
            local(db)?
        };
        #[cfg(not(unix))]
        let (run, attempt) = local(db)?;
        let job = Job {
            principal: actor,
            capabilities: RequestCapabilities {
                local_owner: true,
                ..Default::default()
            },
            definition,
            run,
            attempt,
            cwd: workspace.cwd,
        };
        runtime.spawn(job.execute_scoped(host, slot, hub.as_ref().map(|_| args)));
        Ok(json!({"experimentRunId":id}))
    })
    .await
}

pub(super) fn check_paired_workspace(
    db: &Store,
    host: &Host,
    principal: &Principal,
    request: &serde_json::Value,
    workspace: &pilsner_domain::Workspace,
) -> Result<()> {
    if principal.origin != Origin::Device {
        return Ok(());
    }
    let issuer = host
        .pairing_issuer
        .borrow()
        .clone()
        .context("paired experiment unavailable")?;
    check_editor(db, principal, false, Some(&issuer), workspace)?;
    let mut checked = request.clone();
    checked["workspaceId"] = json!(workspace.id);
    let method = request["type"]
        .as_str()
        .context("missing experiment action")?;
    principal.check(host.policy.as_ref(), method, &checked)?;
    principal.check(
        host.policy.as_ref(),
        "workspace.get",
        &json!({
            "id": workspace.id, "workspaceId": workspace.id,
            "projectId": workspace.project_id, "cwd": workspace.cwd,
        }),
    )
}

fn check_editor(
    db: &Store,
    actor: &Principal,
    local_owner: bool,
    issuer: Option<&Issuer>,
    workspace: &pilsner_domain::Workspace,
) -> Result<()> {
    let paired = actor.origin == Origin::Device;
    if local_owner && !paired {
        return Ok(());
    }
    let subject = collaboration_actor_id(actor, RequestCapabilities::default())?;
    if paired {
        let issuer = issuer.context("paired experiment unavailable")?;
        ensure!(
            !workspace.archived && issuer.allows_interaction(&subject)?,
            "paired experiment unavailable"
        );
    }
    let member = db
        .collaboration_membership(&workspace.id, &subject)?
        .context("experiment workspace membership required")?;
    ensure!(
        member.role.can_edit()
            && !member.revoked
            && (!paired
                || member.subject_kind
                    == pilsner_domain::collaboration::CollaborationSubjectKind::Device),
        "experiment control requires editor role"
    );
    if let Some(expires) = member.expires_at {
        ensure!(
            chrono::DateTime::parse_from_rfc3339(&expires)? > chrono::Utc::now(),
            "experiment workspace membership expired"
        );
    }
    Ok(())
}

pub(super) fn check_swarm_dispatch_grant(
    db: &Store,
    issuer: Option<&Issuer>,
    workspace: &pilsner_domain::Workspace,
    run: &str,
) -> Result<()> {
    let Some(grant) = db.swarm_experiment_device_grant(run)? else {
        return Ok(());
    };
    let device = Principal {
        origin: Origin::Device,
        session: Some(grant.device_id.clone().into()),
    };
    check_editor(db, &device, false, issuer, workspace)?;
    let current = db
        .collaboration_membership(&workspace.id, &grant.device_id)?
        .context("paired swarm membership no longer exists")?;
    ensure!(
        current.id == grant.membership_id && current.revision == grant.membership_revision,
        "paired swarm membership changed since dispatch"
    );
    Ok(())
}

pub(crate) async fn paired_status(host: &Arc<Host>, device: &str) -> Result<bool> {
    let device = device.to_owned();
    host.db
        .call(move |db| db.has_paired_experiment_workspace(&device))
        .await
}

pub(crate) async fn paired_request(
    host: &Arc<Host>,
    principal: &Principal,
    request: &serde_json::Value,
) -> Result<serde_json::Value> {
    ensure!(
        principal.origin == Origin::Device,
        "paired experiment unavailable"
    );
    pilsner_host_links::Operation::experiment(request.clone())?;
    super::handle(
        host,
        principal,
        request,
        &mut Default::default(),
        RequestCapabilities::default(),
    )
    .await
}

pub(super) fn validate_adapter(definition: &ExperimentDefinition) -> Result<()> {
    definition.validate()?;
    let evaluator = &definition.evaluator;
    ensure!(
        !definition.allowed_paths.is_empty() && definition.allowed_paths.len() <= 64,
        "choose 1 to 64 committed input paths"
    );
    ensure!(
        definition.provider_allowlist.is_empty()
            && definition.allowed_commands == [evaluator.command.as_str()],
        "approve exactly one local evaluator"
    );
    ensure!(
        evaluator.metric_name.len() <= 256
            && evaluator.version.len() <= 256
            && definition.hypothesis.len() <= 8192,
        "invalid evaluator metadata"
    );
    evaluator.measured_target_met("0")?;
    if let Some((_, script)) = script_command(&evaluator.command)? {
        ensure!(
            evaluator.protected_paths == [script],
            "choose one protected evaluator file"
        );
    } else {
        ensure!(
            evaluator.protected_paths.is_empty() && evaluator.metric_name == "bytes",
            "expected source byte metric"
        );
    }
    Ok(())
}

pub(super) fn bun_owner(actor: &Principal, local_owner: bool) -> bool {
    local_owner
        && actor.session.is_none()
        && matches!(
            actor.origin,
            Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
        )
}

pub(super) fn check_bun_access(
    actor: &Principal,
    local_owner: bool,
    server_id: &str,
    definition: &ExperimentDefinition,
) -> Result<()> {
    if definition
        .evaluator
        .command
        .starts_with(pilsner_domain::experiment::BUN_EVALUATOR_PREFIX)
    {
        ensure!(
            bun_owner(actor, local_owner)
                && definition.topology == pilsner_domain::experiment::ExperimentHostTarget::Local
                && definition.target_host_id.as_deref() == Some(server_id)
                && definition.budget.provider_budget_cents == 0,
            "Bun evaluation requires the local destination host owner and no provider budget"
        );
        ensure!(bun_available(), "experiment Bun sandbox is unavailable");
    }
    Ok(())
}

pub(super) struct Job {
    pub(super) principal: Principal,
    pub(super) capabilities: RequestCapabilities,
    pub(super) definition: ExperimentDefinition,
    pub(super) run: ExperimentRun,
    pub(super) attempt: String,
    pub(super) cwd: String,
}

struct JobAccess<'a> {
    server_id: &'a str,
    policy: &'a dyn AccessPolicy,
    issuer: Option<Arc<Issuer>>,
}

impl<'a> From<&'a Host> for JobAccess<'a> {
    fn from(host: &'a Host) -> Self {
        Self {
            server_id: &host.server_id,
            policy: host.policy.as_ref(),
            issuer: host.pairing_issuer.borrow().clone(),
        }
    }
}

impl Job {
    fn authorize(
        &self,
        db: &Store,
        access: JobAccess<'_>,
        hub_scope: Option<&serde_json::Value>,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
        let current = db.experiment_run(&self.run.id)?;
        ensure!(
            current.revision == self.run.revision
                && current.status == ExperimentRunStatus::Evaluating,
            "experiment run revision changed"
        );
        let bound = db.workspace(&self.definition.workspace_id)?;
        ensure!(
            !bound.archived && bound.cwd == self.cwd,
            "experiment workspace changed"
        );
        check_editor(
            db,
            &self.principal,
            self.capabilities.local_owner,
            access.issuer.as_deref(),
            &bound,
        )?;
        check_bun_access(
            &self.principal,
            self.capabilities.local_owner,
            access.server_id,
            &self.definition,
        )?;
        check_swarm_dispatch_grant(db, access.issuer.as_deref(), &bound, &self.run.id)?;
        self.principal.check(access.policy,"workspace.get",&json!({"id":bound.id,"workspaceId":bound.id,"projectId":bound.project_id,"cwd":bound.cwd}))?;
        self.principal.check(access.policy,"workspace.experiment.control.request",&json!({
            "type":"workspace.experiment.control.request","workspaceId":bound.id,"experimentId":self.definition.id,
            "runId":self.run.id,"action":"launch","targetHostId":access.server_id,"evaluator":self.definition.evaluator.command
        }))?;
        if let Some(scope) = hub_scope {
            authorize_hub_schedule(access.policy, &self.principal, scope)?;
        }
        let Some(receipt) = db.paired_measurement_receipt_for_run(&self.run.id)? else {
            return Ok(None);
        };
        // A Hub job is authorized by the destination owner. Its paired receipt
        // independently revalidates the originating device and Editor membership.
        let source = if hub_scope.is_some() {
            matches!(self.principal.origin, Origin::Local | Origin::ManagedLocal)
                && self.capabilities.local_owner
                && self.run.id.starts_with("exprun_schedule_")
                && access.policy.bind(Origin::Local)? == self.principal.origin
        } else {
            self.principal.origin == Origin::Device
                && self.principal.session.as_deref() == Some(receipt.device_id.as_str())
                && self.run.id.starts_with("exprun_paired_")
        };
        ensure!(
            source
                && self.attempt == receipt.experiment_attempt_id
                && self.definition.id == receipt.claim.experiment_id,
            "paired measurement claim changed"
        );
        paired_measurement::authorize_receipt(db, &access, &receipt).map(Some)
    }

    async fn measure(
        self: &Arc<Self>,
        host: &Arc<Host>,
        hub_scope: &Option<serde_json::Value>,
    ) -> Result<crate::experiment_evaluator::Measurement, &'static str> {
        let budget = &self.definition.budget;
        let available = budget
            .wall_clock_seconds
            .min(budget.compute_seconds)
            .saturating_sub(self.run.spent_seconds)
            .min(86_400);
        if available == 0 {
            return Err("Experiment time budget exhausted");
        }
        let mut stopping = host.stop.subscribe();
        let permitted = || async {
            let job = Arc::clone(self);
            let target = Arc::clone(host);
            let scope = hub_scope.clone();
            host.db
                .call(move |db| job.authorize(db, target.as_ref().into(), scope.as_ref()))
                .await
                .map_err(|_| AUTHORIZATION_CHANGED)
        };
        let paired = permitted().await?;
        let future = async {
            let cwd = std::path::Path::new(&self.cwd);
            if paired.is_some() {
                crate::experiment_evaluator::evaluate_at(
                    cwd,
                    &self.definition,
                    available,
                    Some(&self.definition.baseline_commit),
                )
                .await
            } else {
                crate::experiment_evaluator::evaluate(cwd, &self.definition, available).await
            }
        };
        tokio::pin!(future);
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let available = paired
            .map(|deadline| (deadline - chrono::Utc::now()).to_std().unwrap_or_default())
            .unwrap_or(Duration::from_secs(available))
            .min(Duration::from_secs(available));
        let end = tokio::time::sleep(available);
        tokio::pin!(end);
        loop {
            tokio::select! {
                biased;
                _=async { let _ = stopping.wait_for(|closing| *closing).await; }=>return Err("Host stopped during evaluation"),
                _=&mut end=>return Err("Experiment time budget exhausted"),
                result=&mut future=>{
                    return result.map_err(|_|"Evaluation failed. Verify the committed inputs, protected evaluator and host sandbox.");
                }
                _=interval.tick()=>{ permitted().await?; },
            }
        }
    }

    fn finish(
        &self,
        db: &mut Store,
        access: JobAccess<'_>,
        elapsed: u64,
        measurement: Result<crate::experiment_evaluator::Measurement, &'static str>,
        hub_scope: Option<&serde_json::Value>,
    ) -> Result<bool> {
        // Check workspace authority in the same writer turn that publishes evidence.
        let finished = match measurement {
            Ok(m) => match self.authorize(db, access, hub_scope) {
                Ok(_) => db.finish_experiment_measurement(
                    &self.run,
                    &self.attempt,
                    elapsed,
                    (&m.value, &m.digest, &m.candidate),
                    m.sweep.as_ref(),
                ),
                Err(_) => db.finish_experiment_attempt(
                    &self.run,
                    &self.attempt,
                    elapsed,
                    Err(AUTHORIZATION_CHANGED),
                ),
            },
            Err(reason) => {
                db.finish_experiment_attempt(&self.run, &self.attempt, elapsed, Err(reason))
            }
        };
        match finished {
            Ok(value) => Ok(value),
            Err(_) => db.finish_experiment_attempt(
                &self.run,
                &self.attempt,
                elapsed,
                Err("Measurement exceeded storage limits or failed validation"),
            ),
        }
    }

    pub(super) async fn execute(self, host: Arc<Host>, slot: tokio::sync::OwnedSemaphorePermit) {
        self.execute_scoped(host, slot, None).await;
    }

    async fn execute_scoped(
        self,
        host: Arc<Host>,
        _slot: tokio::sync::OwnedSemaphorePermit,
        hub_scope: Option<serde_json::Value>,
    ) {
        let job = Arc::new(self);
        let start = tokio::time::Instant::now();
        let measurement = job.measure(&host, &hub_scope).await;
        let elapsed = start.elapsed().as_secs_f64().ceil() as u64;
        let target = Arc::clone(&host);
        let finished = host
            .db
            .call(move |db| {
                job.finish(
                    db,
                    target.as_ref().into(),
                    elapsed,
                    measurement,
                    hub_scope.as_ref(),
                )
            })
            .await;
        if finished.is_err() {
            tracing::warn!("Could not finalize experiment; restart recovery required");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, access::Community, experiment_evaluator};
    use pilsner_domain::{
        Workspace,
        collaboration::{CollaborationRole, CollaborationSubjectKind, WorkspaceMembership},
        experiment::{
            ExperimentBudget, ExperimentEvaluator, ExperimentHostTarget, ExperimentMetricDirection,
        },
    };
    use std::{path::Path, process::Command};

    const SUBJECT: &str = "fixture-editor";
    const NOW: &str = "2026-12-30T00:00:00Z";

    fn fixture_git(cwd: &Path, args: &[&str]) -> Result<()> {
        ensure!(
            Command::new("/usr/bin/git")
                .current_dir(cwd)
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .status()?
                .success(),
            "fixture Git command failed"
        );
        Ok(())
    }

    fn access() -> JobAccess<'static> {
        JobAccess {
            server_id: "host",
            policy: &Community,
            issuer: None,
        }
    }

    struct HubPolicy(std::sync::atomic::AtomicBool);

    impl AccessPolicy for HubPolicy {
        fn authorize(
            &self,
            origin: Origin,
            _: Option<&str>,
            method: &str,
            _: &serde_json::Value,
        ) -> Result<()> {
            ensure!(
                origin == Origin::ManagedLocal,
                "managed local identity required"
            );
            ensure!(
                method != "experiment.hub.dispatch"
                    || self.0.load(std::sync::atomic::Ordering::SeqCst),
                "Hub dispatch revoked"
            );
            Ok(())
        }
    }

    #[tokio::test]
    async fn queued_editor_revocation_blocks_prepared_measurement() -> Result<()> {
        let root = tempfile::tempdir()?;
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo)?;
        std::fs::write(repo.join("data.txt"), b"measure me")?;
        fixture_git(&repo, &["init", "-q"])?;
        fixture_git(&repo, &["add", "data.txt"])?;
        fixture_git(&repo, &["commit", "-qm", "baseline"])?;
        let baseline = experiment_evaluator::pin_baseline(&repo, "HEAD").await?;
        let path = root.path().join("host.db");
        let mut store = Store::open(&path)?;
        let cwd = repo.to_string_lossy().into_owned();
        let project = store.register(&cwd, "Fixture", false)?;
        let workspace = store.create_workspace(
            "fixture",
            Workspace {
                id: "workspace".into(),
                project_id: project.id,
                name: "Fixture".into(),
                cwd: cwd.clone(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let mut membership = WorkspaceMembership {
            id: "editor-membership".into(),
            workspace_id: workspace.id.clone(),
            subject_id: SUBJECT.into(),
            subject_kind: CollaborationSubjectKind::Person,
            role: CollaborationRole::Editor,
            revision: 1,
            created_at: NOW.into(),
            updated_at: NOW.into(),
            expires_at: None,
            revoked: false,
        };
        store.upsert_collaboration_membership(&membership, "owner")?;
        let definition = ExperimentDefinition {
            id: "experiment".into(),
            workspace_id: workspace.id.clone(),
            owner_id: SUBJECT.into(),
            title: "Source bytes".into(),
            objective: "Measure committed bytes".into(),
            hypothesis: String::new(),
            baseline_commit: baseline,
            target_host_id: Some("host".into()),
            topology: ExperimentHostTarget::Local,
            allowed_paths: vec!["data.txt".into()],
            allowed_commands: vec!["pilsner:source-bytes".into()],
            provider_allowlist: Vec::new(),
            budget: ExperimentBudget {
                provider_budget_cents: 0,
                max_attempts: 2,
                ..Default::default()
            },
            evaluator: ExperimentEvaluator {
                command: "pilsner:source-bytes".into(),
                metric_name: "bytes".into(),
                direction: ExperimentMetricDirection::LowerIsBetter,
                target_value: None,
                tolerance: None,
                version: "v1".into(),
                protected_paths: Vec::new(),
            },
            sweep: None,
            created_at: NOW.into(),
            updated_at: NOW.into(),
        };
        store.create_experiment(&definition)?;
        let (run, attempt) =
            store.launch_local_experiment(&definition.id, "run", "attempt", NOW)?;
        let run = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
        let job = Arc::new(Job {
            principal: Principal {
                origin: Origin::Local,
                session: Some(SUBJECT.into()),
            },
            capabilities: RequestCapabilities::default(),
            definition,
            run,
            attempt: attempt.id,
            cwd,
        });
        let db = Database::new(store, &path, None, None)?;
        let measurement = experiment_evaluator::evaluate(&repo, &job.definition, 10).await?;
        let preparing = Arc::clone(&job);
        db.call(move |store| preparing.authorize(store, access(), None))
            .await?;

        let publishing = Arc::clone(&job);
        let (revocation, finalized) = tokio::join!(biased;
            db.call(move |store| store.revoke_collaboration_membership(&workspace.id, SUBJECT, 1, "owner", NOW)),
            db.call(move |store| publishing.finish(store, access(), 1, Ok(measurement), None)),
        );
        assert!(finalized?);
        let revoked = revocation?;
        let run_id = job.run.id.clone();
        let crashed = db
            .call(move |store| {
                assert!(store.experiment_metrics(&run_id)?.is_empty());
                assert!(store.experiment_artifacts(&run_id)?.is_empty());
                assert_eq!(
                    store.experiment_attempts(&run_id)?[0]
                        .failure_reason
                        .as_deref(),
                    Some(AUTHORIZATION_CHANGED)
                );
                store.experiment_run(&run_id)
            })
            .await?;
        assert_eq!(crashed.status, ExperimentRunStatus::Crashed);

        membership.revision = revoked.revision + 1;
        let retrying = Arc::clone(&job);
        let retry = db
            .call(move |store| {
                store.upsert_collaboration_membership(&membership, "owner")?;
                let run = store.control_experiment(&crashed.id, crashed.revision, "retry", NOW)?;
                let attempt = store.experiment_attempts(&run.id)?.pop().unwrap().id;
                let run = store.claim_experiment_attempt(&run, &attempt)?.unwrap();
                Ok(Job {
                    principal: retrying.principal.clone(),
                    capabilities: retrying.capabilities,
                    definition: retrying.definition.clone(),
                    run,
                    attempt,
                    cwd: retrying.cwd.clone(),
                })
            })
            .await?;
        let measurement = experiment_evaluator::evaluate(&repo, &retry.definition, 10).await?;
        let hub_measurement = experiment_evaluator::evaluate(&repo, &retry.definition, 10).await?;
        db.call(move |store| {
            assert!(retry.finish(store, access(), 1, Ok(measurement), None)?);
            let run = store.experiment_run(&retry.run.id)?;
            let metrics = store.experiment_metrics(&run.id)?;
            assert_eq!(run.status, ExperimentRunStatus::Paused);
            assert_eq!(run.attempt_count, 2);
            assert_eq!(metrics.len(), 1);
            assert_eq!(metrics[0].attempt_id, retry.attempt);
            assert_eq!(metrics[0].value, "10");
            assert_eq!(store.experiment_artifacts(&run.id)?.len(), 1);

            let mut definition = retry.definition;
            definition.id = "hub-experiment".into();
            store.create_experiment(&definition)?;
            let (run, attempt) = store.launch_local_experiment(
                &definition.id, "hub-run", "hub-attempt", NOW,
            )?;
            let run = store.claim_experiment_attempt(&run, &attempt.id)?.unwrap();
            let hub = Job {
                principal: Principal { origin: Origin::ManagedLocal, session: None },
                capabilities: RequestCapabilities { local_owner: true, ..Default::default() },
                definition,
                run,
                attempt: attempt.id,
                cwd: retry.cwd,
            };
            let policy = HubPolicy(std::sync::atomic::AtomicBool::new(true));
            let local = || JobAccess { server_id: "host", policy: &policy, issuer: None };
            let scope = json!({"experimentId":hub.definition.id,"workspaceId":hub.definition.workspace_id,"targetHostId":"host"});
            hub.authorize(store, local(), Some(&scope))?;
            policy.0.store(false, std::sync::atomic::Ordering::SeqCst);
            assert!(hub.authorize(store, local(), Some(&scope)).is_err());
            assert!(hub.finish(store, local(), 1, Ok(hub_measurement), Some(&scope))?);
            assert_eq!(store.experiment_run(&hub.run.id)?.status, ExperimentRunStatus::Crashed);
            assert!(store.experiment_metrics(&hub.run.id)?.is_empty());
            assert!(store.experiment_artifacts(&hub.run.id)?.is_empty());
            Ok(())
        })
        .await
    }
}
