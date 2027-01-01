//! A single admitted swarm claim owns a single destination operation.
use super::{
    Authority, Command, Duration, Store, SwarmAttemptResult, SwarmClaim, SwarmDeviceGrant,
    SwarmDispatch, SwarmNode, SwarmNodeKind, SwarmPolicy, SwarmRun, SwarmTopology, Utc, Value,
    experiments, json, swarm_agent,
};
use crate::access::Origin;
use anyhow::{Context, Result, bail, ensure};
use pilsner_domain::experiment::{ExperimentDefinition, ExperimentHostTarget, ExperimentRunStatus};
use std::sync::Arc;

pub(super) fn validate_paired_target(
    host: &str,
    node: &SwarmNode,
    policy: &SwarmPolicy,
    definition: &ExperimentDefinition,
    workspace: &str,
) -> Result<()> {
    ensure!(
        node.kind == SwarmNodeKind::Experiment
            && node.topology == SwarmTopology::Local
            && node.host_id.as_deref() == Some(host)
            && policy.host_allowlist.iter().any(|id| id == host)
            && node.reserved_cents == 0
            && node.agent_id.is_none()
            && node.provider.is_none()
            && node.prompt.is_none()
            && node.experiment_id.as_deref() == Some(definition.id.as_str())
            && definition.workspace_id == workspace
            && definition.owner_id == "local-owner"
            && definition.topology == ExperimentHostTarget::Local
            && definition.target_host_id.as_deref() == Some(host)
            && definition.evaluator.command == "pilsner:source-bytes"
            && definition.budget.provider_budget_cents == 0
            && definition.sweep.is_none(),
        "paired dispatch requires an owner-defined built-in experiment on this host"
    );
    experiments::validate_adapter(definition)
}

pub(super) fn authorize_paired_target(
    db: &Store,
    auth: &Authority,
    node: &SwarmNode,
    policy: &SwarmPolicy,
    workspace: &str,
) -> Result<()> {
    let definition = db.experiment(
        node.experiment_id
            .as_deref()
            .context("experiment missing")?,
    )?;
    validate_paired_target(&auth.host.server_id, node, policy, &definition, workspace)?;
    ensure!(
        auth.authorize(
            db,
            workspace,
            &experiment_action(&auth.host.server_id, &definition)
        )?
        .role
        .can_edit(),
        "experiment permission changed"
    );
    Ok(())
}

fn experiment_action(host: &str, definition: &ExperimentDefinition) -> Value {
    json!({"type":"workspace.experiment.control.request","action":"launch",
        "experimentId":definition.id,"targetHostId":host,"evaluator":definition.evaluator.command})
}

pub(super) struct Job {
    claim: swarm_agent::Claim,
    dispatch: SwarmDispatch,
    paired_request: Option<Value>,
}

impl Job {
    pub(super) fn claim(
        db: &mut Store,
        command: &Command<'_>,
        run: &SwarmRun,
        node: &str,
        attempt: &str,
    ) -> Result<Self> {
        super::paired_agent::authorize_local_dispatch(db, command.authority, &run.id)?;
        let host = &command.authority.host;
        let graph = db
            .swarm_run_definition(&run.id)?
            .context("swarm run has no frozen definition")?;
        swarm_agent::check_review_plan(
            db,
            host,
            &command.authority.principal,
            command.authority.caps.local_owner,
            &graph,
        )?;
        let target = graph
            .nodes
            .iter()
            .find(|item| item.id == node)
            .context("unknown swarm node")?;
        let policy = db.swarm_policy(command.swarm)?;
        let paired = command.authority.principal.origin == Origin::Device;
        let device_grant = if paired {
            ensure!(
                graph.owner_id == "local-owner",
                "paired dispatch requires an owner-defined swarm"
            );
            authorize_paired_target(db, command.authority, target, &policy, &graph.workspace_id)?;
            let member = db
                .collaboration_membership(&graph.workspace_id, &command.actor.id)?
                .context("paired swarm membership missing")?;
            Some(SwarmDeviceGrant {
                device_id: member.subject_id,
                membership_id: member.id,
                membership_revision: member.revision,
            })
        } else {
            None
        };
        if target.topology == SwarmTopology::Hub || target.hub_measurement.is_some() {
            ensure!(
                !paired && graph.owner_id == "local-owner",
                "Hub placement requires a local owner"
            );
            #[cfg(unix)]
            super::hub_measurement::ready(db, command.authority, &graph.workspace_id, target)?;
            if target.is_paired_hub_measurement() {
                super::measurement::admit(command.authority, target, &policy)?;
            }
            #[cfg(not(unix))]
            bail!("Hub placement unavailable on this host");
        } else if target.paired_measurement.is_some() || target.paired_agent.is_some() {
            ensure!(
                graph.owner_id == "local-owner",
                "paired placement requires an owner-defined swarm"
            );
            super::measurement::admit(command.authority, target, &policy)?;
        } else {
            ensure!(
                target.topology == SwarmTopology::Local
                    && target
                        .host_id
                        .as_ref()
                        .is_none_or(|id| id == &host.server_id)
                    && (policy.host_allowlist.is_empty()
                        || policy.host_allowlist.contains(&host.server_id)),
                "choose an authorized local node on the destination host"
            );
            if target.kind == SwarmNodeKind::Experiment {
                let id = target
                    .experiment_id
                    .as_deref()
                    .context("experiment missing")?;
                let definition = db.experiment(id)?;
                ensure!(
                    definition.workspace_id == graph.workspace_id
                        && definition.topology == ExperimentHostTarget::Local
                        && definition
                            .target_host_id
                            .as_ref()
                            .is_none_or(|id| id == &host.server_id)
                        && target.reserved_cents == 0
                        && target.agent_id.is_none()
                        && target.provider.is_none(),
                    "experiment does not match the swarm destination"
                );
                experiments::validate_adapter(&definition)?;
                ensure!(
                    !definition
                        .evaluator
                        .command
                        .starts_with(pilsner_domain::experiment::BUN_EVALUATOR_PREFIX),
                    "confirm and run the Bun evaluator directly in Research"
                );
                ensure!(
                    definition.evaluator.command == "pilsner:source-bytes"
                        || command.authority.caps.local_owner,
                    "Python evaluation requires the destination host owner"
                );
                command.authority.principal.check(host.policy.as_ref(),"workspace.experiment.control.request",
                &json!({"type":"workspace.experiment.control.request","workspaceId":graph.workspace_id,
                    "experimentId":id,"action":"launch","targetHostId":host.server_id,"evaluator":definition.evaluator.command}))?;
            } else {
                ensure!(
                    command.authority.caps.local_owner,
                    "swarm agent dispatch requires the authenticated host owner"
                );
                let provider = target
                    .provider
                    .as_ref()
                    .context("choose an agent and provider for this node")?;
                ensure!(
                    target.agent_id.is_some()
                        && target
                            .prompt
                            .as_ref()
                            .is_some_and(|p| !p.trim().is_empty() && p.len() <= 8192)
                        && matches!(
                            target.kind,
                            SwarmNodeKind::Analysis
                                | SwarmNodeKind::Coding
                                | SwarmNodeKind::Testing
                                | SwarmNodeKind::Review
                                | SwarmNodeKind::Provider
                                | SwarmNodeKind::Evaluation
                        ),
                    "assign an eligible agent and a bounded prompt before dispatch"
                );
                ensure!(
                    policy.provider_allowlist.contains(provider),
                    "add the selected provider to the swarm allowlist"
                );
                ensure!(
                    provider == "mock" || target.reserved_cents > 0,
                    "the node requires a positive cost estimate"
                );
            }
        }
        let claim = swarm_agent::Claim {
            attempt_id: attempt.into(),
            worker_id: pilsner_domain::id("swarmworker"),
            policy_revision: command.policy,
        };
        let dispatch = db
            .claim_swarm_attempt_with_device(
                &run.id,
                &SwarmClaim {
                    attempt_id: attempt.into(),
                    expected_run_revision: run.revision,
                    expected_policy_revision: command.policy,
                    worker_id: claim.worker_id.clone(),
                    reserved_cents: target.reserved_cents,
                },
                command.now,
                device_grant.as_ref(),
            )?
            .context("swarm has no available child slot or its budget expired")?;
        Ok(Self {
            claim,
            dispatch,
            paired_request: paired.then(|| command.body.clone()),
        })
    }

    pub(super) async fn execute(self, auth: Authority) {
        if self.dispatch.node.paired_measurement.is_some()
            || self.dispatch.node.paired_agent.is_some()
        {
            super::measurement::follow(auth, self.dispatch, self.claim.worker_id, true).await;
            return;
        }
        let result = if self.dispatch.node.topology == SwarmTopology::Hub {
            #[cfg(unix)]
            {
                self.hub_experiment(&auth).await
            }
            #[cfg(not(unix))]
            {
                Err(anyhow::anyhow!("Hub placement unavailable"))
            }
        } else if self.dispatch.node.kind == SwarmNodeKind::Experiment {
            self.experiment(&auth).await
        } else {
            self.agent(&auth).await
        };
        // Only durable destination receipts may settle an interrupted host.
        if *auth.host.stop.borrow() {
            return;
        }
        let result=result.unwrap_or_else(|_| SwarmAttemptResult {
            success:false, spent_cents:self.dispatch.reserved_cents,summary:None,metrics:Default::default(),
            failure_reason:Some("Dispatch was refused or interrupted. Check the destination, permissions and workspace before retrying.".into()),
        });
        let claim = self.claim;
        let publication_host = Arc::clone(&auth.host);
        let finished = auth
            .host
            .db
            .call(move |db| {
                let current = db.read_swarm_dispatch_claim(
                    &claim.attempt_id,
                    claim.policy_revision,
                    &claim.worker_id,
                )?;
                if current.attempt.status != "running" {
                    return Ok(());
                }
                let result = if super::paired_agent::authorize_work(
                    db,
                    &publication_host,
                    &current.attempt.run_id,
                )
                .is_ok()
                {
                    result
                } else {
                    SwarmAttemptResult {
                        success: false,
                        spent_cents: result.spent_cents,
                        summary: None,
                        metrics: Default::default(),
                        failure_reason: Some("Paired agent workflow authorization ended.".into()),
                    }
                };
                db.finish_swarm_attempt(
                    &claim.attempt_id,
                    claim.policy_revision,
                    &claim.worker_id,
                    &result,
                    &Utc::now().to_rfc3339(),
                )?;
                Ok(())
            })
            .await;
        if finished.is_err() {
            tracing::warn!("Could not persist swarm worker outcome; check the recorded claim");
        }
    }

    async fn current(&self, auth: &Authority) -> Result<()> {
        let claim = self.claim.clone();
        let guard = auth.clone();
        let run = self.dispatch.attempt.run_id.clone();
        let paired_request = self.paired_request.clone();
        auth.host
            .db
            .call(move |db| {
                let dispatch = db.read_swarm_dispatch_claim(
                    &claim.attempt_id,
                    claim.policy_revision,
                    &claim.worker_id,
                )?;
                super::paired_agent::authorize_local_dispatch(db, &guard, &run)?;
                let actor = guard.authorize(
                    db,
                    &dispatch.workspace_id,
                    &paired_request.unwrap_or_else(|| json!({
                        "type":"workspace.swarm.node.request","runId":run,"nodeId":dispatch.node.id,
                        "attemptId":claim.attempt_id,"operation":{"action":"dispatch"}
                    })),
                )?;
                if dispatch.node.kind == SwarmNodeKind::Experiment
                    && dispatch.node.hub_measurement.is_none()
                {
                    let issuer = guard.host.pairing_issuer.borrow().clone();
                    let workspace = db.workspace(&dispatch.workspace_id)?;
                    experiments::check_swarm_dispatch_grant(
                        db,
                        issuer.as_deref(),
                        &workspace,
                        &format!("exprun_swarm_{}", claim.attempt_id),
                    )?;
                }
                ensure!(
                    actor.role.can_edit()
                        && dispatch.attempt.status == "running"
                        && chrono::DateTime::parse_from_rfc3339(&dispatch.deadline_at)?
                            > Utc::now(),
                    "swarm dispatch is no longer active"
                );
                Ok(())
            })
            .await
    }

    async fn agent(&self, auth: &Authority) -> Result<SwarmAttemptResult> {
        use swarm_agent::State;
        let host = &auth.host;
        let claim = &self.claim;
        let expected = claim.receipt(
            self.dispatch
                .node
                .agent_id
                .clone()
                .context("missing assigned agent")?,
        )?;
        let receipt = swarm_agent::dispatch(host, &auth.principal, auth.caps, claim).await?;
        ensure!(
            receipt == expected,
            "agent queue returned a different dispatch receipt"
        );
        let mut stop = host.stop.subscribe();
        let mut poll = tokio::time::interval(Duration::from_millis(300));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _=stop.wait_for(|s|*s)=>bail!("host stopped while observing agent"),
                _=poll.tick()=>{}
            }
            if self.current(auth).await.is_err() {
                let _ =
                    swarm_agent::cancel_pending(host, &auth.principal, auth.caps, claim, &receipt)
                        .await;
                bail!("swarm authorization changed");
            }
            let outcome =
                swarm_agent::status(host, &auth.principal, auth.caps, claim, &receipt).await?;
            if matches!(outcome.state, State::Queued | State::Running) {
                continue;
            }
            if outcome.state == State::Held {
                swarm_agent::cancel_pending(host, &auth.principal, auth.caps, claim, &receipt)
                    .await?;
                bail!("swarm agent is held");
            }
            let success = outcome.state == State::Completed;
            return Ok(SwarmAttemptResult {
                success,
                spent_cents: outcome
                    .confirmed_charge_cents
                    .unwrap_or(self.dispatch.reserved_cents),
                failure_reason: (!success).then(|| outcome.summary.into()),
                summary: Some(format!("{}: {}", outcome.summary, receipt.message_id)),
                metrics: Default::default(),
            });
        }
    }

    #[cfg(unix)]
    async fn hub_experiment(&self, auth: &Authority) -> Result<SwarmAttemptResult> {
        use super::hub_measurement::{Binding, prepare};
        use pilsner_hub_connector::status::pickup;
        let pin = self
            .dispatch
            .node
            .hub_measurement
            .as_ref()
            .context("Missing Hub offer")?;
        let (worker, target, id) = prepare(auth, &self.dispatch).await?;
        self.current(auth).await?;
        ensure!(
            pin.expires_ms > Utc::now().timestamp_millis(),
            "Hub offer expired"
        );
        let job = pickup::claim_swarm(&worker, pin, &target, &self.claim.attempt_id).await?;
        let binding = Binding::new(
            auth.clone(),
            self.dispatch.clone(),
            self.claim.worker_id.clone(),
            id.clone(),
        );
        let admitted = super::super::hub_experiments::admit_reviewed(
            auth.host.clone(),
            &job,
            None,
            Some(binding),
            None,
        )
        .await;
        match admitted {
            Ok(receipt) if receipt["experimentRunId"] == id => {
                // Lost reporting must not authorize a second launch or let a
                // downstream task proceed before the local Keep decision.
                if pickup::report(&worker, &job, Some(&id)).await.is_err() {
                    tracing::warn!("Hub did not confirm the Research launch receipt");
                }
                self.observe_experiment(auth, id, std::future::ready(()))
                    .await
            }
            _ => {
                let _ = pickup::report(&worker, &job, None).await;
                bail!("Hub measurement was not admitted")
            }
        }
    }

    async fn experiment(&self, auth: &Authority) -> Result<SwarmAttemptResult> {
        let host = &auth.host;
        let slot = Arc::clone(&host.experiment_slots)
            .try_acquire_owned()
            .context("all experiment slots are busy")?;
        let guard = auth.clone();
        let claim = self.claim.clone();
        let id = self
            .dispatch
            .node
            .experiment_id
            .clone()
            .context("missing experiment")?;
        let experiment_run = format!("exprun_swarm_{}", claim.attempt_id);
        let launch_id = experiment_run.clone();
        let paired_request = self.paired_request.clone();
        let job = host
            .db
            .call(move |db| {
                let now = Utc::now().to_rfc3339();
                let task = db.validate_swarm_dispatch(
                    &claim.attempt_id,
                    claim.policy_revision,
                    &claim.worker_id,
                    &now,
                )?;
                let definition = db.experiment(&id)?;
                let workspace = db.workspace(&task.workspace_id)?;
                ensure!(
                    definition.workspace_id == workspace.id
                        && task.node.experiment_id.as_deref() == Some(id.as_str()),
                    "experiment workspace or identity changed"
                );
                if let Some(request) = paired_request {
                    validate_paired_target(
                        &guard.host.server_id,
                        &task.node,
                        &task.policy,
                        &definition,
                        &workspace.id,
                    )?;
                    ensure!(
                        guard
                            .authorize(db, &workspace.id, &request)?
                            .role
                            .can_edit(),
                        "swarm permission changed"
                    );
                    let issuer = guard.host.pairing_issuer.borrow().clone();
                    experiments::check_swarm_dispatch_grant(
                        db,
                        issuer.as_deref(),
                        &workspace,
                        &launch_id,
                    )?;
                }
                let action = experiment_action(&guard.host.server_id, &definition);
                ensure!(
                    guard.authorize(db, &workspace.id, &action)?.role.can_edit(),
                    "experiment permission changed"
                );
                let (run, attempt) = db.launch_local_experiment(
                    &id,
                    &launch_id,
                    &pilsner_domain::id("expattempt"),
                    &now,
                )?;
                let run = db
                    .claim_experiment_attempt(&run, &attempt.id)?
                    .context("experiment launch went stale")?;
                Ok(experiments::Job {
                    principal: guard.principal,
                    capabilities: guard.caps,
                    definition,
                    run,
                    attempt: attempt.id,
                    cwd: workspace.cwd,
                })
            })
            .await?;
        let evaluation = job.execute(host.clone(), slot);
        self.observe_experiment(auth, experiment_run, evaluation)
            .await
    }

    async fn observe_experiment(
        &self,
        auth: &Authority,
        experiment_run: String,
        evaluation: impl std::future::Future<Output = ()>,
    ) -> Result<SwarmAttemptResult> {
        let host = &auth.host;
        let mut shutdown = host.stop.subscribe();
        let mut poll = tokio::time::interval(Duration::from_millis(350));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tokio::pin!(evaluation);
        let mut evaluating = true;
        loop {
            let stopping = tokio::select! {
                _=shutdown.wait_for(|s|*s)=>true,
                _=&mut evaluation,if evaluating=>{evaluating=false;false},
                _=poll.tick()=>false
            };
            ensure!(!stopping, "host stopped while observing experiment");
            let inactive = self.current(auth).await.is_err();
            let run_id = experiment_run.clone();
            let task = self.dispatch.clone();
            let outcome = host
                .db
                .call(move |db| {
                    if inactive {
                        let current = db.experiment_run(&run_id)?;
                        use ExperimentRunStatus as Status;
                        if matches!(
                            current.status,
                            Status::Running | Status::Evaluating | Status::Paused
                        ) {
                            db.control_experiment(
                                &run_id,
                                current.revision,
                                "cancel",
                                &Utc::now().to_rfc3339(),
                            )?;
                        }
                        bail!("swarm stopped during experiment");
                    }
                    db.linked_experiment_result(&task, &run_id)
                })
                .await?;
            if let Some(result) = outcome {
                return Ok(result);
            }
        }
    }
}
