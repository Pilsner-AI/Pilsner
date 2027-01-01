//! Admit exactly one frozen swarm attempt to an existing agent's native queue.
use super::{Host, RequestCapabilities, json};
use crate::access::Principal;
use anyhow::{Context, Result, ensure};
use pilsner_domain::swarm::{
    SwarmDefinition, SwarmNode, SwarmNodeKind, SwarmPolicy, SwarmReviewer, SwarmTopology,
};
use pilsner_providers::LaunchRequest;
use pilsner_storage::{Agent, Store};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) struct Claim {
    pub attempt_id: String,
    pub policy_revision: i64,
    pub worker_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Receipt {
    pub agent_id: String,
    pub message_id: String,
}

impl Claim {
    pub(crate) fn receipt(&self, agent_id: String) -> Result<Receipt> {
        Ok(Receipt {
            agent_id,
            message_id: pilsner_storage::swarm_queue_id(&queue_key(self)?),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum State {
    Queued,
    Held,
    Running,
    Completed,
    Failed,
    Interrupted,
    Withdrawn,
    Canceled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub state: State,
    pub summary: &'static str,
    pub confirmed_charge_cents: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct QueueGrant {
    claim: Claim,
    workspace: String,
    provider: String,
    agent: String,
    local_owner: bool,
}

fn queue_key(claim: &Claim) -> Result<String> {
    let attempt = &claim.attempt_id;
    ensure!(
        !attempt.is_empty()
            && attempt.len() <= 128
            && attempt
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "invalid swarm attempt identity"
    );
    Ok(format!("swarm-agent-v1:{attempt}"))
}

fn target(
    node: &SwarmNode,
    policy: &SwarmPolicy,
    server_id: &str,
    reserved_cents: u64,
) -> Result<(String, String)> {
    ensure!(
        node.topology == SwarmTopology::Local
            && node.host_id.as_deref().is_none_or(|id| id == server_id),
        "swarm agent must run on the local host"
    );
    ensure!(
        policy.host_allowlist.is_empty() || policy.host_allowlist.iter().any(|id| id == server_id),
        "local host is not allowed by swarm policy"
    );
    ensure!(
        matches!(
            node.kind,
            SwarmNodeKind::Analysis
                | SwarmNodeKind::Coding
                | SwarmNodeKind::Testing
                | SwarmNodeKind::Review
                | SwarmNodeKind::Provider
                | SwarmNodeKind::Evaluation
        ),
        "node cannot dispatch an agent turn"
    );
    ensure!(
        node.experiment_id.is_none(),
        "experiment nodes require their own dispatcher"
    );
    let agent = node
        .agent_id
        .clone()
        .context("swarm node is not bound to an agent")?;
    let provider = node
        .provider
        .clone()
        .context("swarm node is not bound to a provider")?;
    ensure!(
        policy.provider_allowlist.contains(&provider),
        "provider is not allowed by swarm policy"
    );
    ensure!(
        provider == "mock" || reserved_cents > 0,
        "swarm provider requires a positive budget reservation"
    );
    ensure!(
        node.reserved_cents == reserved_cents,
        "swarm provider reservation does not match the frozen node"
    );
    Ok((agent, provider))
}

fn active_agent(db: &Store, id: &str, workspace: &str, provider: Option<&str>) -> Result<Agent> {
    let record = db.agent(id)?;
    ensure!(
        !record.archived && record.workspace_id == workspace && !db.workspace(workspace)?.archived,
        "swarm agent must be active in the same workspace"
    );
    ensure!(
        provider.is_none_or(|provider| record.provider == provider),
        "swarm agent provider changed"
    );
    Ok(record)
}

pub(super) fn check_scope(
    db: &Store,
    host: &Host,
    actor: &Principal,
    agent: &Agent,
    method: &str,
    prompt: Option<&str>,
) -> Result<()> {
    let workspace = db.workspace(&agent.workspace_id)?;
    actor.check(
        host.policy.as_ref(),
        "workspace.get",
        &json!({"id":workspace.id,
        "workspaceId":workspace.id,"projectId":workspace.project_id,"cwd":workspace.cwd}),
    )?;
    let mut resource = json!({"id":agent.id,"agentId":agent.id,"workspaceId":workspace.id,
        "projectId":workspace.project_id,"cwd":workspace.cwd,"provider":agent.provider});
    actor.check(host.policy.as_ref(), "agent.get", &resource)?;
    if let Some(prompt) = prompt {
        resource["prompt"] = json!(prompt);
        resource["activeTurnBehavior"] = json!("queue");
        actor.check(
            host.policy.as_ref(),
            "send_agent_message_request",
            &resource,
        )?;
    }
    actor.check(host.policy.as_ref(), method, &resource)
}

// Only carry the effective provider controls into the database writer.
pub(crate) struct BoundLaunch {
    provider: pilsner_providers::Provider,
    model: Option<String>,
    cwd: std::path::PathBuf,
    native_approval: Option<pilsner_domain::native_approval::NativeOptions>,
}

impl From<&LaunchRequest> for BoundLaunch {
    fn from(launch: &LaunchRequest) -> Self {
        Self {
            provider: launch.provider,
            model: launch.model.clone(),
            cwd: launch.cwd.clone(),
            native_approval: launch.native_approval.clone(),
        }
    }
}

fn check_reviewer(
    db: &Store,
    host: &Host,
    agent: &Agent,
    pin: &SwarmReviewer,
    launch: Option<&BoundLaunch>,
) -> Result<()> {
    let settings = host
        .config
        .try_read()
        .context("provider settings are changing")?;
    let workspace = db.workspace(&agent.workspace_id)?;
    let context = crate::dispatch::workspace_context(workspace.cwd.into());
    let configured = agent
        .model
        .as_deref()
        .context("reviewer has no selected model")?;
    ensure!(
        !agent.background
            && agent.id == pin.agent_id
            && agent.provider == "codex"
            && settings
                .catalog
                .permits_pinned_codex_model(&context, configured, &pin.model),
        "reviewer model changed or is unavailable; prepare a new review"
    );
    let native = pilsner_domain::native_approval::select(&agent.provider_options)
        .map_err(|message| anyhow::anyhow!(message))?;
    ensure!(
        native.as_ref().is_some_and(|(adapter, options)| *adapter
            == pilsner_domain::native_approval::Adapter::Codex
            && options
                .get("sandbox_mode")
                .is_some_and(|v| v == "read-only")
            && options.get("approval_policy").is_some_and(|v| v == "never")
            && options.get("web_search").is_some_and(|v| v == "disabled")),
        "reviewer no longer has the required read-only settings"
    );
    if let Some(launch) = launch {
        ensure!(
            launch.provider == pilsner_providers::Provider::Codex
                && launch.model.as_deref() == Some(pin.model.as_str())
                && launch.native_approval == native
                && launch.cwd == context.cwd,
            "review launch no longer matches the pinned model and settings"
        );
    }
    Ok(())
}

pub(super) fn check_review_plan(
    db: &Store,
    host: &Host,
    actor: &Principal,
    owner: bool,
    graph: &SwarmDefinition,
) -> Result<()> {
    if !graph.is_change_review() {
        return Ok(());
    }
    graph.validate_review()?;
    ensure!(
        owner
            && !host.remote_listener
            && actor.session.is_none()
            && matches!(
                actor.origin,
                crate::access::Origin::Local | crate::access::Origin::ManagedLocal
            ),
        "read-only reviews require a local owner connection"
    );
    for reviewer in graph.read_only_review.iter().flatten() {
        let agent = active_agent(db, &reviewer.agent_id, &graph.workspace_id, Some("codex"))?;
        check_scope(db, host, actor, &agent, "fetch_agent_request", None)?;
        check_reviewer(db, host, &agent, reviewer, None)?;
    }
    Ok(())
}

impl QueueGrant {
    pub(crate) fn validate(
        &self,
        db: &Store,
        host: &Host,
        actor: &Principal,
        id: &str,
        launch: &BoundLaunch,
    ) -> Result<()> {
        ensure!(
            self.local_owner && self.agent == id && !*host.stop.borrow(),
            "swarm agent authority changed"
        );
        let claim = db.validate_swarm_dispatch(
            &self.claim.attempt_id,
            self.claim.policy_revision,
            &self.claim.worker_id,
            &chrono::Utc::now().to_rfc3339(),
        )?;
        super::swarm::paired_agent::authorize_work(db, host, &claim.attempt.run_id)?;
        let (agent, provider) = target(
            &claim.node,
            &claim.policy,
            &host.server_id,
            claim.reserved_cents,
        )?;
        ensure!(
            self.agent == agent
                && self.provider == provider
                && self.workspace == claim.workspace_id,
            "swarm agent target changed"
        );
        ensure!(
            launch.provider == pilsner_providers::Provider::Mock || claim.reserved_cents > 0,
            "swarm provider requires a positive budget reservation"
        );
        let agent = active_agent(db, id, &self.workspace, Some(&self.provider))?;
        if let Some(pin) = &claim.read_only_reviewer {
            check_reviewer(db, host, &agent, pin, Some(launch))?;
        }
        check_scope(
            db,
            host,
            actor,
            &agent,
            "agent.send",
            Some(
                claim
                    .node
                    .prompt
                    .as_deref()
                    .context("missing frozen swarm prompt")?,
            ),
        )
    }
}

pub(super) async fn dispatch(
    host: &Arc<Host>,
    actor: &Principal,
    capabilities: RequestCapabilities,
    claim: &Claim,
) -> Result<Receipt> {
    ensure!(
        capabilities.local_owner,
        "swarm agent dispatch requires the authenticated host owner"
    );
    let key = queue_key(claim)?;
    let mock_enabled = host.config.read().await.catalog.enabled_adapter("mock")
        == Some(pilsner_catalog::Adapter::Mock);
    let current = Arc::clone(host);
    let actor = actor.clone();
    let claim = claim.clone();
    let (receipt, inserted) = host
        .db
        .call(move |db| {
            let frozen = db.validate_swarm_dispatch(
                &claim.attempt_id,
                claim.policy_revision,
                &claim.worker_id,
                &chrono::Utc::now().to_rfc3339(),
            )?;
            super::swarm::paired_agent::authorize_work(db, &current, &frozen.attempt.run_id)?;
            let (agent_id, provider) = target(
                &frozen.node,
                &frozen.policy,
                &current.server_id,
                frozen.reserved_cents,
            )?;
            ensure!(
                frozen.reserved_cents > 0 || (provider == "mock" && mock_enabled),
                "swarm provider requires a positive budget reservation"
            );
            let prompt = frozen
                .node
                .prompt
                .as_deref()
                .context("missing frozen swarm prompt")?;
            ensure!(
                !prompt.trim().is_empty() && prompt.len() <= 12 * 1024 && !prompt.contains('\0'),
                "invalid frozen swarm prompt"
            );
            let agent = active_agent(db, &agent_id, &frozen.workspace_id, Some(&provider))?;
            if let Some(pin) = &frozen.read_only_reviewer {
                check_reviewer(db, &current, &agent, pin, None)?;
            }
            check_scope(db, &current, &actor, &agent, "agent.send", Some(prompt))?;
            ensure!(!*current.stop.borrow(), "host is shutting down");
            let (message_id, new) = db.enqueue_swarm_turn(&agent_id, &key, prompt)?;
            if new {
                current.grants.assign_swarm(
                    &agent_id,
                    &message_id,
                    actor,
                    QueueGrant {
                        claim,
                        workspace: frozen.workspace_id,
                        provider,
                        agent: agent_id.clone(),
                        local_owner: true,
                    },
                );
            }
            Ok((
                Receipt {
                    agent_id,
                    message_id,
                },
                new.then_some(agent),
            ))
        })
        .await?;
    if let Some(agent) = inserted {
        host.queue_changed(&receipt.agent_id);
        let _ = host.kick(agent).await;
    }
    Ok(receipt)
}

pub(super) async fn status(
    host: &Arc<Host>,
    actor: &Principal,
    capabilities: RequestCapabilities,
    claim: &Claim,
    receipt: &Receipt,
) -> Result<Status> {
    observe(host, actor, capabilities, claim, receipt, false).await
}

pub(super) async fn cancel_pending(
    host: &Arc<Host>,
    actor: &Principal,
    capabilities: RequestCapabilities,
    claim: &Claim,
    receipt: &Receipt,
) -> Result<Status> {
    observe(host, actor, capabilities, claim, receipt, true).await
}

async fn observe(
    host: &Arc<Host>,
    actor: &Principal,
    capabilities: RequestCapabilities,
    claim: &Claim,
    receipt: &Receipt,
    cancel: bool,
) -> Result<Status> {
    ensure!(
        capabilities.local_owner,
        "swarm agent status requires the authenticated host owner"
    );
    let worker = if cancel {
        host.lock_worker(&receipt.agent_id).await
    } else {
        None
    };
    let key = queue_key(claim)?;
    let current = Arc::clone(host);
    let actor = actor.clone();
    let receipt_ref = receipt;
    let receipt = receipt.clone();
    let claim = claim.clone();
    let (status, withdrawal, active) = host
        .db
        .call(move |db| {
            ensure!(
                db.swarm_queue_receipt(&key)?.as_deref() == Some(receipt.message_id.as_str()),
                "swarm queue receipt does not match the attempt"
            );
            let frozen = db.read_swarm_dispatch_claim(
                &claim.attempt_id,
                claim.policy_revision,
                &claim.worker_id,
            )?;
            ensure!(
                frozen.node.agent_id.as_deref() == Some(receipt.agent_id.as_str()),
                "swarm queue receipt does not match the node"
            );
            let agent = active_agent(db, &receipt.agent_id, &frozen.workspace_id, None)?;
            let state = db
                .send_outcome(&receipt.agent_id, &receipt.message_id)?
                .context("swarm queue receipt does not match the agent")?;
            let active = cancel
                && state == "running"
                && db.dispatching(&receipt.agent_id, &receipt.message_id)?;
            check_scope(
                db,
                &current,
                &actor,
                &agent,
                if active {
                    "agent.stop"
                } else if cancel {
                    "queue.remove"
                } else {
                    "agent.get"
                },
                None,
            )?;
            let withdrawn = cancel
                && matches!(state.as_str(), "queued" | "held")
                && !db.dispatching(&receipt.agent_id, &receipt.message_id)?;
            if withdrawn {
                db.update_pending(&receipt.agent_id, &receipt.message_id, "remove", None)?;
                current.grants.take(&receipt.agent_id, &receipt.message_id);
            }
            Ok((
                summarize(if withdrawn { "withdrawn" } else { &state })?,
                withdrawn,
                active,
            ))
        })
        .await?;
    if withdrawal {
        host.queue_changed(&receipt_ref.agent_id);
    }
    if active && let Some((worker, _gate)) = worker {
        // Only the durable terminal frame can change a running receipt.
        let _ = worker.interrupt_swarm_turn(&receipt_ref.message_id).await;
    }
    Ok(status)
}

fn summarize(outcome: &str) -> Result<Status> {
    let (state, summary) = match outcome {
        "queued" => (State::Queued, "Agent turn queued"),
        "held" => (State::Held, "Agent turn held"),
        "running" => (State::Running, "Agent turn running"),
        "completed" => (State::Completed, "Agent turn completed"),
        "failed" => (State::Failed, "Agent turn failed"),
        "interrupted" => (State::Interrupted, "Agent turn interrupted"),
        "withdrawn" => (State::Withdrawn, "Agent turn withdrawn"),
        "cancelled" | "canceled" => (State::Canceled, "Agent turn canceled"),
        _ => anyhow::bail!("unknown swarm agent queue outcome"),
    };
    Ok(Status {
        state,
        summary,
        confirmed_charge_cents: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::swarm::SwarmRiskClass;

    #[test]
    fn admitted_target_is_bound_to_local_existing_agent_and_exact_reservation() -> Result<()> {
        let mut node = SwarmNode {
            id: "fixture".into(),
            title: "Analyze".into(),
            kind: SwarmNodeKind::Analysis,
            depends_on: vec![],
            risk_class: SwarmRiskClass::R0,
            max_attempts: 1,
            agent_id: Some("existing-agent".into()),
            host_id: Some("local".into()),
            required_artifacts: vec![],
            topology: SwarmTopology::Local,
            provider: Some("paid".into()),
            experiment_id: None,
            paired_measurement: None,
            hub_measurement: None,
            paired_agent: None,
            prompt: Some("Inspect the fixture".into()),
            reserved_cents: 7,
        };
        let policy = SwarmPolicy {
            provider_allowlist: vec!["paid".into()],
            host_allowlist: vec!["local".into()],
            ..Default::default()
        };
        assert_eq!(
            target(&node, &policy, "local", 7)?,
            ("existing-agent".into(), "paid".into())
        );
        assert!(target(&node, &policy, "foreign", 7).is_err());
        assert!(target(&node, &policy, "local", 0).is_err());
        assert!(target(&node, &policy, "local", 6).is_err());
        assert!(target(&node, &SwarmPolicy::default(), "local", 7).is_err());
        node.kind = SwarmNodeKind::Terminal;
        assert!(target(&node, &policy, "local", 7).is_err());
        Ok(())
    }

    #[test]
    fn receipt_has_stable_attempt_identity_and_status_never_exposes_provider_output() -> Result<()>
    {
        let claim = Claim {
            attempt_id: "fixture-attempt".into(),
            worker_id: "operator".into(),
            policy_revision: 1,
        };
        let mut retry = claim.clone();
        retry.attempt_id = "retry-attempt".into();
        assert_eq!(
            claim.receipt("agent".into())?,
            claim.receipt("agent".into())?
        );
        assert_ne!(
            claim.receipt("agent".into())?,
            retry.receipt("agent".into())?
        );
        assert_eq!(
            summarize("completed")?,
            Status {
                state: State::Completed,
                summary: "Agent turn completed",
                confirmed_charge_cents: None
            }
        );
        assert!(summarize("untrusted summary with prompt text").is_err());
        Ok(())
    }
}
