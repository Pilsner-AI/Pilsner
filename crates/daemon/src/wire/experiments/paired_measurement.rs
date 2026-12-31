//! Destination-only bridge from a paired claim to a frozen Research run.
use super::*;
use chrono::{DateTime, Utc};
use pilsner_domain::{
    Workspace, collaboration::WorkspaceMembership, experiment::ExperimentHostTarget,
};
use pilsner_storage::{ManagedResearchOffer, PairedMeasurementClaim, PairedMeasurementReceipt};
use serde_json::Value;
use sha2::{Digest, Sha256};

const UNAVAILABLE: &str = "Paired measurement unavailable";
const MAX_ITEMS: usize = 64;

#[cfg(unix)]
pub(in crate::wire) mod hub;
mod managed;
pub(crate) use managed::configure as manage_research_offer;

fn target(
    db: &Store,
    access: &JobAccess<'_>,
    principal: &Principal,
    id: &str,
) -> Result<(ExperimentDefinition, Workspace, WorkspaceMembership, String)> {
    let device = device(access, principal)?;
    let definition = db.experiment(id)?;
    let workspace = db.workspace(&definition.workspace_id)?;
    ensure!(
        definition.owner_id == "local-owner"
            && definition.topology == ExperimentHostTarget::Local
            && definition.target_host_id.as_deref() == Some(access.server_id)
            && definition.evaluator.command == "pilsner:source-bytes"
            && definition.budget.provider_budget_cents == 0
            && definition.sweep.is_none()
            && matches!(definition.baseline_commit.len(), 40 | 64)
            && lower_hex(&definition.baseline_commit),
        "{UNAVAILABLE}"
    );
    validate_adapter(&definition)?;
    check_editor(db, principal, false, access.issuer.as_deref(), &workspace)?;
    let grant = db
        .collaboration_membership(&workspace.id, &device)?
        .context(UNAVAILABLE)?;
    principal.check(
        access.policy,
        "workspace.get",
        &json!({
            "id":workspace.id, "workspaceId":workspace.id,
            "projectId":workspace.project_id, "cwd":workspace.cwd,
        }),
    )?;
    let action = "workspace.experiment.control.request";
    principal.check(
        access.policy,
        action,
        &json!({
            "type": action, "action": "launch", "workspaceId": workspace.id,
            "experimentId": definition.id, "targetHostId": access.server_id,
            "evaluator": definition.evaluator.command,
        }),
    )?;
    let canonical = serde_json::to_vec(&(
        "pilsner:paired-measurement:v1",
        access.server_id,
        &definition,
        &workspace.project_id,
        &workspace.cwd,
        &device,
        &grant.id,
        grant.revision,
    ))?;
    let binding = base16ct::lower::encode_string(&Sha256::digest(canonical));
    Ok((definition, workspace, grant, binding))
}

fn device(access: &JobAccess<'_>, principal: &Principal) -> Result<String> {
    ensure!(principal.origin == Origin::Device, "{UNAVAILABLE}");
    let device = collaboration_actor_id(principal, RequestCapabilities::default())?;
    let issuer = access.issuer.as_deref().context(UNAVAILABLE)?;
    ensure!(issuer.allows_interaction(&device)?, "{UNAVAILABLE}");
    principal.check(access.policy, "connect", &Value::Null)?;
    Ok(device)
}

fn lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn checked_deadline(claim: &PairedMeasurementClaim) -> Result<DateTime<Utc>> {
    ensure!(claim.deadline_at.len() <= 64, "{UNAVAILABLE}");
    Ok(DateTime::parse_from_rfc3339(&claim.deadline_at)?.with_timezone(&Utc))
}

fn validate_claim(claim: &PairedMeasurementClaim, host: &str) -> Result<DateTime<Utc>> {
    ensure!(
        [
            &claim.workspace_id,
            &claim.experiment_id,
            &claim.source_host_id,
            &claim.run_id,
            &claim.attempt_id,
            &claim.worker_id,
        ]
        .into_iter()
        .all(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        }) && claim.source_host_id != host
            && claim.binding.len() == 64
            && lower_hex(&claim.binding),
        "{UNAVAILABLE}"
    );
    checked_deadline(claim)
}

fn check_receipt(
    receipt: &PairedMeasurementReceipt,
    claim: &PairedMeasurementClaim,
    grant: &WorkspaceMembership,
) -> Result<()> {
    ensure!(
        receipt.claim == *claim
            && receipt.device_id == grant.subject_id
            && receipt.membership_id == grant.id
            && receipt.membership_revision == grant.revision,
        "{UNAVAILABLE}"
    );
    Ok(())
}

pub(super) fn authorize_receipt(
    db: &Store,
    access: &JobAccess<'_>,
    receipt: &PairedMeasurementReceipt,
) -> Result<DateTime<Utc>> {
    check_receipt_grant(db, access, receipt)?;
    let deadline = checked_deadline(&receipt.claim)?;
    ensure!(deadline > Utc::now(), "{UNAVAILABLE}");
    Ok(deadline)
}

fn check_receipt_grant(
    db: &Store,
    access: &JobAccess<'_>,
    receipt: &PairedMeasurementReceipt,
) -> Result<()> {
    let principal = Principal {
        origin: Origin::Device,
        session: Some(receipt.device_id.clone().into()),
    };
    let (_, _, grant, binding) = target(db, access, &principal, &receipt.claim.experiment_id)?;
    if access.policy.bind(Origin::Local)? == Origin::ManagedLocal {
        if receipt.experiment_run_id.starts_with("exprun_schedule_") {
            #[cfg(unix)]
            {
                let offer = db
                    .managed_research_offer(&receipt.claim.binding)?
                    .context(UNAVAILABLE)?;
                let pin = offer.hub_pin.context(UNAVAILABLE)?;
                ensure!(
                    crate::wire::swarm::hub_measurement::scheduled_id(
                        &pin,
                        &receipt.claim.experiment_id,
                        access.server_id,
                    )? == receipt.experiment_run_id
                        && offer.reserved_claim.as_ref() == Some(&receipt.claim),
                    UNAVAILABLE
                );
                managed::check_offer(db, access, &receipt.claim, &grant, &binding, Some(&pin))?;
                let owner = Principal {
                    origin: Origin::ManagedLocal,
                    session: None,
                };
                authorize_hub_schedule(
                    access.policy,
                    &owner,
                    &json!({
                        "workspaceId":receipt.claim.workspace_id, "experimentId":receipt.claim.experiment_id,
                        "targetHostId":access.server_id, "scheduleId":pin.schedule_id,
                    }),
                )?;
            }
            #[cfg(not(unix))]
            anyhow::bail!(UNAVAILABLE);
        } else {
            managed::check_offer(db, access, &receipt.claim, &grant, &binding, None)?;
        }
        return check_receipt(receipt, &receipt.claim, &grant);
    }
    let expected = if receipt.experiment_run_id.starts_with("exprun_schedule_") {
        ensure!(
            access.policy.bind(Origin::Local)? == Origin::Local,
            UNAVAILABLE
        );
        bind_schedule(&binding, &receipt.experiment_run_id)?
    } else {
        binding
    };
    ensure!(receipt.claim.binding == expected, "{UNAVAILABLE}");
    check_receipt(receipt, &receipt.claim, &grant)
}

fn bind_schedule(binding: &str, run: &str) -> Result<String> {
    let canonical = serde_json::to_vec(&("pilsner:paired-hub:v1", binding, run))?;
    Ok(base16ct::lower::encode_string(&Sha256::digest(canonical)))
}

pub(in crate::wire) fn check_paired_measurement_decision(
    db: &Store,
    host: &Host,
    actor: &Principal,
    caps: RequestCapabilities,
    request: &Value,
    run: &ExperimentRun,
    record: &pilsner_domain::experiment::ExperimentDecisionRecord,
) -> Result<()> {
    let Some(receipt) = db.paired_measurement_receipt_for_run(&record.run_id)? else {
        return Ok(());
    };
    if host.policy.bind(Origin::Local)? == Origin::ManagedLocal {
        ensure!(
            actor.origin == Origin::ManagedLocal && actor.session.is_none() && caps.local_owner,
            UNAVAILABLE
        );
    }
    let workspace = db.workspace(&receipt.claim.workspace_id)?;
    let role =
        authorize_destination_reviewer(db, host.policy.as_ref(), actor, caps, request, &workspace)?;
    ensure!(role.can_edit(), "{UNAVAILABLE}");
    if record.decision == pilsner_domain::experiment::ExperimentDecision::Keep {
        ensure!(!*host.stop.borrow(), "{UNAVAILABLE}");
        let access = JobAccess::from(host);
        if run.status == ExperimentRunStatus::Kept {
            // Storage still requires an exact replay of the original decision.
            check_receipt_grant(db, &access, &receipt)?;
        } else {
            authorize_receipt(db, &access, &receipt)?;
        }
    }
    Ok(())
}

fn check_reviewer(actor: &Principal) -> Result<()> {
    ensure!(actor.origin != Origin::Device, "{UNAVAILABLE}");
    Ok(())
}

pub(in crate::wire) fn authorize_destination_reviewer(
    db: &Store,
    policy: &dyn AccessPolicy,
    actor: &Principal,
    caps: RequestCapabilities,
    request: &Value,
    workspace: &Workspace,
) -> Result<pilsner_domain::collaboration::CollaborationRole> {
    check_reviewer(actor)?;
    actor.check(policy, "workspace.get", &json!({
        "id":workspace.id, "workspaceId":workspace.id, "cwd":workspace.cwd, "projectId":workspace.project_id,
    }))?;
    let mut scoped = request.clone();
    scoped["workspaceId"] = json!(workspace.id);
    actor.check(
        policy,
        request["type"].as_str().context(UNAVAILABLE)?,
        &scoped,
    )?;
    super::super::collaboration_role_in_store(db, actor, caps, &workspace.id)
}

pub(in crate::wire) fn research_runs(
    db: &Store,
    actor: &Principal,
    experiment: &str,
) -> Result<(
    Vec<ExperimentRun>,
    Vec<pilsner_domain::experiment::ExperimentMetric>,
)> {
    let mut runs = db.experiment_runs(experiment)?;
    let mut history = db.experiment_metric_history(experiment)?;
    if actor.origin == Origin::Device {
        let mut hidden = std::collections::HashSet::new();
        for run in &runs {
            if db.paired_measurement_receipt_for_run(&run.id)?.is_some() {
                hidden.insert(run.id.clone());
            }
        }
        runs.retain(|run| !hidden.contains(&run.id));
        history.retain(|metric| !hidden.contains(&metric.run_id));
    }
    Ok((runs, history))
}

fn reply(
    claim: &PairedMeasurementClaim,
    id: Option<&str>,
    status: &str,
    bytes: Option<u64>,
) -> Value {
    let mut value = json!({
        "workspaceId":claim.workspace_id, "experimentId":claim.experiment_id,
        "binding":claim.binding, "sourceHostId":claim.source_host_id,
        "runId":claim.run_id, "attemptId":claim.attempt_id, "workerId":claim.worker_id,
        "experimentRunId":id, "status":status,
    });
    if let Some(bytes) = bytes {
        value["bytes"] = json!(bytes);
    }
    value
}

fn result(
    db: &Store,
    definition: &ExperimentDefinition,
    receipt: &PairedMeasurementReceipt,
) -> Result<Value> {
    use ExperimentRunStatus as Status;
    let run = db.experiment_run(&receipt.experiment_run_id)?;
    let (status, bytes) = match run.status {
        Status::Running | Status::Preparing | Status::Evaluating => ("running", None),
        Status::Paused => ("review", None),
        Status::Kept => (
            "kept",
            Some(db.kept_paired_measurement_bytes(receipt, definition)?),
        ),
        Status::Discarded => ("discarded", None),
        Status::Crashed => ("crashed", None),
        Status::Canceled => ("canceled", None),
        Status::Draft => anyhow::bail!("{UNAVAILABLE}"),
    };
    Ok(reply(&receipt.claim, Some(&run.id), status, bytes))
}

fn catalog(db: &Store, access: &JobAccess<'_>, principal: &Principal) -> Result<Value> {
    let device = device(access, principal)?;
    let mut items = Vec::new();
    for id in db.paired_measurement_candidates(&device, access.server_id)? {
        if let Ok((definition, workspace, _, binding)) = target(db, access, principal, &id)
            && !definition.title.chars().any(char::is_control)
            && definition.title.len() <= 256
        {
            items.push(json!({
                "workspaceId":workspace.id, "experimentId":definition.id,
                "title":definition.title, "baselineCommit":definition.baseline_commit, "binding":binding,
            }));
        }
        if items.len() == MAX_ITEMS {
            break;
        }
    }
    Ok(json!({"items":items}))
}

pub(crate) async fn paired_measurement(
    host: &Arc<Host>,
    principal: &Principal,
    request: &Value,
    managed_route: bool,
) -> Result<Value> {
    #[cfg(unix)]
    if !managed_route && request.get("hubMeasurement").is_some() {
        return hub::request(host, principal, request, false)
            .await
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE));
    }
    let host = Arc::clone(host);
    let principal = principal.clone();
    let request = request.clone();
    let runtime = tokio::runtime::Handle::current();
    let db = host.db.clone();
    db.call(move |db| {
        let access = JobAccess::from(host.as_ref());
        let bound = access.policy.bind(Origin::Local)?;
        ensure!(
            if managed_route {
                cfg!(unix)
                    && !host.remote_listener
                    && host.listen.ip().is_loopback()
                    && bound == Origin::ManagedLocal
                    && !*host.stop.borrow()
            } else {
                bound == Origin::Local
            },
            UNAVAILABLE
        );
        let mut request = request.as_object().cloned().context(UNAVAILABLE)?;
        let action = request.remove("action").context(UNAVAILABLE)?;
        let action = action.as_str().context(UNAVAILABLE)?;
        if action == "catalog" {
            if managed_route {
                return managed::catalog(db, &access, &principal, Value::Object(request));
            }
            ensure!(request.is_empty(), "{UNAVAILABLE}");
            return catalog(db, &access, &principal);
        }
        ensure!(
            matches!(action, "launch" | "status" | "cancel"),
            "{UNAVAILABLE}"
        );
        let claim: PairedMeasurementClaim = serde_json::from_value(Value::Object(request))?;
        let deadline = validate_claim(&claim, access.server_id)?;
        let now = Utc::now();
        ensure!(deadline <= now + chrono::Duration::days(7), "{UNAVAILABLE}");
        let (definition, workspace, grant, binding) =
            target(db, &access, &principal, &claim.experiment_id)?;
        ensure!(workspace.id == claim.workspace_id, UNAVAILABLE);
        if managed_route {
            managed::check_offer(db, &access, &claim, &grant, &binding, None)?;
        } else {
            ensure!(binding == claim.binding, UNAVAILABLE);
        }
        if let Some(receipt) = db.paired_measurement_receipt(&claim)? {
            check_receipt(&receipt, &claim, &grant)?;
            if action == "cancel" {
                let run = db.experiment_run(&receipt.experiment_run_id)?;
                if matches!(
                    run.status,
                    ExperimentRunStatus::Running
                        | ExperimentRunStatus::Evaluating
                        | ExperimentRunStatus::Paused
                ) {
                    db.control_experiment(&run.id, run.revision, "cancel", &now.to_rfc3339())?;
                }
            }
            return result(db, &definition, &receipt);
        }
        if db.paired_measurement_canceled(&claim, &grant.subject_id, deadline.timestamp_millis())? {
            return Ok(reply(&claim, None, "canceled", None));
        }
        if action == "status" || (action == "cancel" && deadline <= now) {
            return Ok(reply(&claim, None, "missing", None));
        }
        if action == "cancel" {
            db.cancel_unclaimed_paired_measurement(
                &claim,
                &grant.subject_id,
                now.timestamp_millis(),
                deadline.timestamp_millis(),
            )?;
            return Ok(reply(&claim, None, "canceled", None));
        }
        ensure!(
            deadline > Utc::now() && !*host.stop.borrow(),
            "{UNAVAILABLE}"
        );
        let slot = Arc::clone(&host.experiment_slots)
            .try_acquire_owned()
            .context(UNAVAILABLE)?;
        let receipt = if managed_route {
            db.claim_managed_research(
                claim,
                &definition,
                &grant,
                &now.to_rfc3339(),
                now.timestamp_millis(),
            )?
        } else {
            db.claim_paired_measurement(claim, &definition, &grant, &now.to_rfc3339())?
        };
        let run = db.experiment_run(&receipt.experiment_run_id)?;
        let response = reply(&receipt.claim, Some(&run.id), "running", None);
        let job = Job {
            principal,
            capabilities: RequestCapabilities::default(),
            definition,
            run,
            attempt: receipt.experiment_attempt_id,
            cwd: workspace.cwd,
        };
        runtime.spawn(job.execute(host, slot));
        Ok(response)
    })
    .await
    .map_err(|_| anyhow::anyhow!(UNAVAILABLE))
}

#[cfg(unix)]
pub(crate) async fn managed_hub_research(
    host: &Arc<Host>,
    principal: &Principal,
    request: &Value,
) -> Result<Value> {
    pilsner_host_links::Operation::managed_hub_research(request.clone())?;
    hub::request(host, principal, request, true)
        .await
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::{
        collaboration::{CollaborationRole, CollaborationSubjectKind},
        experiment::{
            ExperimentBudget, ExperimentDecision, ExperimentDecisionRecord, ExperimentEvaluator,
            ExperimentMetricDirection,
        },
        id,
    };

    #[test]
    fn receipt_survives_reopen_and_bytes_require_keep_on_destination() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("host.db");
        let mut db = Store::open(&path)?;
        let (workspace, _, _) = db.open_project("fixture", "/paired-fixture", "Paired", false)?;
        let now = Utc::now();
        let end = now + chrono::Duration::minutes(5);
        let now_text = now.to_rfc3339();
        let definition = ExperimentDefinition {
            id: id("exp"),
            workspace_id: workspace.id.clone(),
            owner_id: "local-owner".into(),
            title: "Frozen bytes".into(),
            objective: "Count bytes".into(),
            hypothesis: "Use committed inputs".into(),
            baseline_commit: "a".repeat(40),
            target_host_id: Some("host_b".into()),
            topology: ExperimentHostTarget::Local,
            allowed_paths: vec!["src".into()],
            allowed_commands: vec!["pilsner:source-bytes".into()],
            provider_allowlist: vec![],
            budget: ExperimentBudget {
                provider_budget_cents: 0,
                ..Default::default()
            },
            evaluator: ExperimentEvaluator {
                command: "pilsner:source-bytes".into(),
                metric_name: "bytes".into(),
                direction: ExperimentMetricDirection::LowerIsBetter,
                target_value: None,
                tolerance: None,
                version: "1".into(),
                protected_paths: vec![],
            },
            sweep: None,
            created_at: now_text.clone(),
            updated_at: now_text.clone(),
        };
        db.create_experiment(&definition)?;
        let mut grant = WorkspaceMembership {
            id: id("membership"),
            workspace_id: workspace.id,
            subject_id: "dev_fixture".into(),
            subject_kind: CollaborationSubjectKind::Device,
            role: CollaborationRole::Editor,
            revision: 1,
            created_at: now_text.clone(),
            updated_at: now_text.clone(),
            expires_at: None,
            revoked: false,
        };
        db.upsert_collaboration_membership(&grant, "local-owner")?;
        assert_eq!(
            db.paired_measurement_candidates(&grant.subject_id, "host_b")?,
            [definition.id.as_str()]
        );
        assert!(
            db.paired_measurement_candidates(&grant.subject_id, "host_other")?
                .is_empty()
        );
        let claim = PairedMeasurementClaim {
            workspace_id: grant.workspace_id.clone(),
            experiment_id: definition.id.clone(),
            binding: "1".repeat(64),
            source_host_id: "host_a".into(),
            run_id: "swarmrun_fixture".into(),
            attempt_id: "swarmattempt_fixture".into(),
            worker_id: "swarmworker_fixture".into(),
            deadline_at: end.to_rfc3339(),
        };
        let reviewer = Principal {
            origin: Origin::Local,
            session: Some("reviewer".into()),
        };
        let reviewer_workspace = db.workspace(&grant.workspace_id)?;
        let reviewer_grant = WorkspaceMembership {
            id: id("membership"),
            subject_id: "reviewer".into(),
            subject_kind: CollaborationSubjectKind::Person,
            ..grant.clone()
        };
        db.upsert_collaboration_membership(&reviewer_grant, "local-owner")?;
        let request = json!({"type":"workspace.experiment.decision.request"});
        let caps = RequestCapabilities::default();
        let policy = crate::access::Community;
        assert!(
            authorize_destination_reviewer(
                &db,
                &policy,
                &reviewer,
                caps,
                &request,
                &reviewer_workspace,
            )?
            .can_edit()
        );
        db.revoke_collaboration_membership(
            &grant.workspace_id,
            "reviewer",
            1,
            "local-owner",
            &now_text,
        )?;
        assert!(
            authorize_destination_reviewer(
                &db,
                &policy,
                &reviewer,
                caps,
                &request,
                &reviewer_workspace,
            )
            .is_err()
        );

        let mut canceled = claim.clone();
        canceled.attempt_id = "canceled_attempt".into();
        let end = validate_claim(&canceled, "host_b")?.timestamp_millis();
        assert!(!db.paired_measurement_canceled(&canceled, &grant.subject_id, end)?);
        db.cancel_unclaimed_paired_measurement(
            &canceled,
            &grant.subject_id,
            now.timestamp_millis(),
            end,
        )?;
        assert!(
            db.claim_paired_measurement(canceled.clone(), &definition, &grant, &now_text)
                .is_err()
        );
        assert!(db.experiment_runs(&definition.id)?.is_empty());

        let receipt = db.claim_paired_measurement(claim.clone(), &definition, &grant, &now_text)?;
        let run = db.experiment_run(&receipt.experiment_run_id)?;
        assert_eq!(result(&db, &definition, &receipt)?["status"], "running");
        assert!(
            db.claim_paired_measurement(claim.clone(), &definition, &grant, &now_text)
                .is_err()
        );
        assert!(db.finish_experiment_attempt(
            &run,
            &receipt.experiment_attempt_id,
            1,
            Ok(("7", &"b".repeat(64), &definition.baseline_commit)),
        )?);
        assert!(
            db.kept_paired_measurement_bytes(&receipt, &definition)
                .is_err()
        );
        let review = result(&db, &definition, &receipt)?;
        assert_eq!(review["status"], "review");
        assert!(review.get("bytes").is_none());

        let device = Principal {
            origin: Origin::Device,
            session: Some(grant.subject_id.clone().into()),
        };
        let owner = Principal {
            origin: Origin::Local,
            session: None,
        };
        assert!(check_reviewer(&device).is_err());
        assert!(check_reviewer(&owner).is_ok());
        let (runs, metrics) = research_runs(&db, &device, &definition.id)?;
        assert!(runs.is_empty() && metrics.is_empty());
        let (runs, metrics) = research_runs(&db, &owner, &definition.id)?;
        assert_eq!(runs[0].id, receipt.experiment_run_id);
        assert_eq!(metrics[0].value, "7");
        assert_eq!(db.experiment_artifacts(&run.id)?.len(), 1);
        let record = ExperimentDecisionRecord {
            id: id("decision"),
            run_id: run.id,
            decision: ExperimentDecision::Keep,
            reason: "Confirmed at B".into(),
            actor_id: "local-owner".into(),
            idempotency_key: id("receipt"),
            created_at: now_text.clone(),
        };
        assert!(db.decide_experiment(&record)?.1);
        drop(db);
        let mut db = Store::open(&path)?;
        db.recover_experiments()?;
        let stored = db.paired_measurement_receipt(&claim)?.unwrap();
        assert_eq!(stored.experiment_run_id, receipt.experiment_run_id);
        assert!(db.paired_measurement_canceled(&canceled, &grant.subject_id, end)?);
        check_receipt(&stored, &claim, &grant)?;
        let mut wrong = claim.clone();
        wrong.worker_id = "other_worker".into();
        assert!(check_receipt(&stored, &wrong, &grant).is_err());
        grant.revision += 1;
        assert!(check_receipt(&stored, &claim, &grant).is_err());
        assert_eq!(result(&db, &definition, &stored)?["bytes"], 7);
        assert!(
            db.claim_paired_measurement(claim.clone(), &definition, &grant, &now_text)
                .is_err()
        );
        assert_eq!(db.experiment_runs(&definition.id)?.len(), 1);
        let before = (now - chrono::Duration::minutes(5)).to_rfc3339();
        let expired_deadline = (now - chrono::Duration::minutes(1)).to_rfc3339();
        for (index, trigger) in ["inspect", "reopen", "launch"].into_iter().enumerate() {
            let mut stale = claim.clone();
            stale.attempt_id = format!("expired_{index}");
            stale.deadline_at.clone_from(&expired_deadline);
            let expired = db.claim_paired_measurement(stale, &definition, &grant, &before)?;
            let run = db.experiment_run(&expired.experiment_run_id)?;
            assert!(db.finish_experiment_attempt(
                &run,
                &expired.experiment_attempt_id,
                1,
                Ok(("6", &"c".repeat(64), &definition.baseline_commit)),
            )?);
            assert_eq!(result(&db, &definition, &expired)?["status"], "review");
            match trigger {
                "inspect" => db.expire_paired_experiment(&definition.id)?,
                "reopen" => {
                    drop(db);
                    db = Store::open(&path)?;
                    db.recover_experiments()?;
                }
                _ => {
                    db.launch_local_experiment(
                        &definition.id,
                        "next-run",
                        "next-attempt",
                        &now_text,
                    )?;
                }
            }
            let response = result(&db, &definition, &expired)?;
            assert_eq!(response["status"], "canceled");
            assert!(response.get("bytes").is_none());
            assert_eq!(db.experiment_metrics(&run.id)?[0].value, "6");
            assert_eq!(result(&db, &definition, &stored)?["bytes"], 7);
        }
        Ok(())
    }
}
