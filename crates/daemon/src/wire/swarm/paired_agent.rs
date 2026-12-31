//! Destination admission for a request to run an existing fixed local Swarm step.
use super::{Authority, Host, RequestCapabilities, collaboration_actor_id};
use crate::access::{Origin, Principal};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use pilsner_domain::{
    Agent, Workspace,
    collaboration::{CollaborationSubjectKind, WorkspaceMembership},
    swarm::{
        SwarmActor, SwarmControl, SwarmDefinition, SwarmPolicy, SwarmRiskClass, SwarmRun,
        SwarmRunStatus,
    },
};
use pilsner_storage::{PairedAgentReceipt, PairedAgentRequest, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const UNAVAILABLE: &str = "Paired agent workflow unavailable";
const MAX_ITEMS: usize = 64;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Claim {
    action: String,
    workspace_id: String,
    swarm_id: String,
    binding: String,
    source_host_id: String,
    run_id: String,
    attempt_id: String,
    worker_id: String,
    deadline_at: String,
}

struct Offer {
    graph: SwarmDefinition,
    workspace: Workspace,
    agent: Agent,
    grant: WorkspaceMembership,
    policy_revision: i64,
    definition_digest: String,
    binding: String,
}

fn local_target(
    db: &Store,
    host: &Host,
    graph: &SwarmDefinition,
    policy: &SwarmPolicy,
) -> Result<(Workspace, Agent)> {
    let origin = host.policy.bind(Origin::Local)?;
    ensure!(
        matches!(origin, Origin::Local | Origin::ManagedLocal),
        UNAVAILABLE
    );
    if origin == Origin::ManagedLocal {
        ensure!(
            cfg!(unix)
                && host.listen.ip().is_loopback()
                && !host.remote_listener
                && !*host.stop.borrow()
                && policy.host_allowlist.contains(&host.server_id),
            UNAVAILABLE
        );
        host.policy.authorize(
            origin,
            None,
            "swarm.placement.offer",
            &json!({"workspaceId":graph.workspace_id, "swarmId":graph.id}),
        )?;
    }
    let node = graph.paired_agent_offer_node()?;
    let workspace = db.workspace(&graph.workspace_id)?;
    let agent = db.agent(node.agent_id.as_deref().context(UNAVAILABLE)?)?;
    let provider = node.provider.as_deref().context(UNAVAILABLE)?;
    ensure!(
        graph.owner_id == "local-owner"
            && !workspace.archived
            && !agent.archived
            && agent.workspace_id == workspace.id
            && agent.provider == provider
            && !provider.chars().any(char::is_control)
            && provider.len() <= 128
            && policy.provider_allowlist.iter().any(|id| id == provider)
            && (policy.host_allowlist.is_empty()
                || policy.host_allowlist.contains(&host.server_id))
            && node.risk_class.level() >= SwarmRiskClass::R2.level()
            && node
                .prompt
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty() && p.len() <= 8192 && !p.contains('\0'))
            && node.reserved_cents <= graph.budget.provider_budget_cents
            && (provider == "mock" || node.reserved_cents > 0),
        "{UNAVAILABLE}"
    );
    Ok((workspace, agent))
}

pub(super) fn owner_can_offer(
    db: &Store,
    auth: &Authority,
    graph: &SwarmDefinition,
    policy: &SwarmPolicy,
) -> bool {
    is_owner(&auth.principal, auth.caps, &auth.host)
        && local_target(db, &auth.host, graph, policy).is_ok()
}

fn is_owner(principal: &Principal, caps: RequestCapabilities, host: &Host) -> bool {
    caps.local_owner
        && !host.remote_listener
        && principal.session.is_none()
        && matches!(principal.origin, Origin::Local | Origin::ManagedLocal)
        && host
            .policy
            .bind(Origin::Local)
            .is_ok_and(|bound| bound == principal.origin)
}

fn paired_device(host: &Host, principal: &Principal) -> Result<String> {
    ensure!(
        principal.origin == Origin::Device && !*host.stop.borrow(),
        "{UNAVAILABLE}"
    );
    let device = collaboration_actor_id(principal, RequestCapabilities::default())?;
    let issuer = host.pairing_issuer.borrow().clone().context(UNAVAILABLE)?;
    ensure!(issuer.allows_interaction(&device)?, "{UNAVAILABLE}");
    principal.check(host.policy.as_ref(), "connect", &Value::Null)?;
    Ok(device)
}

fn valid_membership(grant: &WorkspaceMembership, now: DateTime<Utc>) -> Result<()> {
    ensure!(
        grant.subject_kind == CollaborationSubjectKind::Device
            && !grant.revoked
            && grant.role.can_edit(),
        "{UNAVAILABLE}"
    );
    if let Some(expires_at) = &grant.expires_at {
        ensure!(
            DateTime::parse_from_rfc3339(expires_at)? > now,
            "{UNAVAILABLE}"
        );
    }
    Ok(())
}

fn binding(
    host_id: &str,
    workspace: &Workspace,
    graph_digest: &str,
    policy_revision: i64,
    agent: &Agent,
    grant: &WorkspaceMembership,
) -> Result<String> {
    // Do not bind transient session or usage fields, which change during the turn.
    let scope = serde_json::to_vec(&(
        "pilsner:paired-agent:v1",
        host_id,
        &workspace.id,
        &workspace.project_id,
        &workspace.cwd,
        graph_digest,
        policy_revision,
        &agent.id,
        &agent.provider,
        &agent.model,
        &agent.mode_id,
        &agent.thinking_option_id,
        &agent.provider_options,
        &grant.subject_id,
        &grant.id,
        grant.revision,
    ))?;
    Ok(base16ct::lower::encode_string(&Sha256::digest(scope)))
}

fn lookup(
    db: &Store,
    host: &Host,
    principal: &Principal,
    swarm: &str,
    now: DateTime<Utc>,
) -> Result<Offer> {
    let device = paired_device(host, principal)?;
    let graph = db.swarm_definition(swarm)?;
    principal.check(
        host.policy.as_ref(),
        "swarm.placement.receive",
        &json!({"workspaceId":graph.workspace_id,"swarmId":graph.id}),
    )?;
    let policy = db.swarm_policy(swarm)?;
    ensure!(policy.allow_paired_agent_requests, "{UNAVAILABLE}");
    let (workspace, agent) = local_target(db, host, &graph, &policy)?;
    let grant = db
        .collaboration_membership(&workspace.id, &device)?
        .context(UNAVAILABLE)?;
    valid_membership(&grant, now)?;
    principal.check(host.policy.as_ref(), "workspace.get", &json!({
        "id":workspace.id,"workspaceId":workspace.id,"projectId":workspace.project_id,"cwd":workspace.cwd,
    }))?;
    principal.check(
        host.policy.as_ref(),
        "workspace.swarm.inspect.request",
        &json!({
            "workspaceId":workspace.id,"swarmId":graph.id,
        }),
    )?;
    principal.check(
        host.policy.as_ref(),
        "workspace.swarm.control.request",
        &json!({
            "action":"run","workspaceId":workspace.id,"swarmId":graph.id,
        }),
    )?;
    let policy_revision = db.swarm_policy_revision(swarm)?;
    let definition_digest = Store::swarm_definition_digest(&graph)?;
    let binding = binding(
        &host.server_id,
        &workspace,
        &definition_digest,
        policy_revision,
        &agent,
        &grant,
    )?;
    Ok(Offer {
        graph,
        workspace,
        agent,
        grant,
        policy_revision,
        definition_digest,
        binding,
    })
}

fn catalog(db: &Store, host: &Host, principal: &Principal, now: DateTime<Utc>) -> Result<Value> {
    let device = paired_device(host, principal)?;
    let mut items = Vec::new();
    for id in db.paired_agent_candidates(&device, MAX_ITEMS)? {
        if let Ok(offer) = lookup(db, host, principal, &id, now)
            && !offer.graph.title.chars().any(char::is_control)
            && offer.graph.title.len() <= 256
            && let Ok(node) = offer.graph.paired_agent_offer_node()
        {
            items.push(json!({
                "workspaceId":offer.workspace.id,"swarmId":offer.graph.id,"agentId":offer.agent.id,
                "title":offer.graph.title,"kind":node.kind,"provider":offer.agent.provider,
                "riskClass":node.risk_class,"reservedCents":node.reserved_cents,"binding":offer.binding,
            }));
        }
    }
    Ok(json!({"items":items}))
}

fn receipt_key(claim: &Claim) -> Result<String> {
    Ok(base16ct::lower::encode_string(&Sha256::digest(
        serde_json::to_vec(&(
            "pilsner:paired-agent-request:v1",
            &claim.source_host_id,
            &claim.run_id,
            &claim.attempt_id,
        ))?,
    )))
}

fn to_request(
    host: &Host,
    claim: &Claim,
    offer: &Offer,
    now: DateTime<Utc>,
) -> Result<PairedAgentRequest> {
    let deadline = DateTime::parse_from_rfc3339(&claim.deadline_at)?.with_timezone(&Utc);
    ensure!(
        claim.source_host_id != host.server_id
            && claim.workspace_id == offer.workspace.id
            && claim.binding == offer.binding
            && deadline.timestamp() > now.timestamp()
            && deadline <= now + chrono::Duration::days(1),
        "{UNAVAILABLE}"
    );
    Ok(PairedAgentRequest {
        workspace_id: claim.workspace_id.clone(),
        swarm_id: claim.swarm_id.clone(),
        device_id: offer.grant.subject_id.clone(),
        membership_id: offer.grant.id.clone(),
        membership_revision: offer.grant.revision,
        source_host_id: claim.source_host_id.clone(),
        source_run_id: claim.run_id.clone(),
        source_attempt_id: claim.attempt_id.clone(),
        source_worker_id: claim.worker_id.clone(),
        request_id: receipt_key(claim)?,
        binding: claim.binding.clone(),
        expected_definition_digest: offer.definition_digest.clone(),
        expected_policy_revision: offer.policy_revision,
        deadline_epoch: deadline.timestamp(),
        reserved_cents: offer.graph.paired_agent_offer_node()?.reserved_cents,
    })
}

fn offer_still_matches(
    request: &PairedAgentRequest,
    offer: &Offer,
    now: DateTime<Utc>,
) -> Result<()> {
    ensure!(
        request.deadline_epoch > now.timestamp()
            && request.workspace_id == offer.workspace.id
            && request.swarm_id == offer.graph.id
            && request.device_id == offer.grant.subject_id
            && request.membership_id == offer.grant.id
            && request.membership_revision == offer.grant.revision
            && request.binding == offer.binding
            && request.expected_definition_digest == offer.definition_digest
            && request.expected_policy_revision == offer.policy_revision
            && request.reserved_cents == offer.graph.paired_agent_offer_node()?.reserved_cents,
        "{UNAVAILABLE}"
    );
    Ok(())
}

fn check_live(
    db: &Store,
    host: &Host,
    receipt: &PairedAgentReceipt,
    now: DateTime<Utc>,
) -> Result<()> {
    let request = &receipt.request;
    let principal = Principal {
        origin: Origin::Device,
        session: Some(request.device_id.clone().into()),
    };
    let offer = lookup(db, host, &principal, &request.swarm_id, now)?;
    offer_still_matches(request, &offer, now)?;
    if let Some(run_id) = &receipt.run_id {
        let frozen = db.swarm_run_definition(run_id)?.context(UNAVAILABLE)?;
        ensure!(
            Store::swarm_definition_digest(&frozen)? == request.expected_definition_digest,
            "{UNAVAILABLE}"
        );
    }
    Ok(())
}

pub(in crate::wire) fn authorize_work(db: &Store, host: &Host, run_id: &str) -> Result<()> {
    if let Some(receipt) = db.paired_agent_request_for_run(run_id)? {
        check_live(db, host, &receipt, Utc::now())?;
    }
    Ok(())
}

pub(super) fn authorize_local_dispatch(db: &Store, auth: &Authority, run_id: &str) -> Result<()> {
    if let Some(receipt) = db.paired_agent_request_for_run(run_id)? {
        ensure!(
            is_owner(&auth.principal, auth.caps, &auth.host),
            "{UNAVAILABLE}"
        );
        check_live(db, &auth.host, &receipt, Utc::now())?;
    }
    Ok(())
}

pub(super) fn incoming(db: &Store, auth: &Authority, run_id: &str) -> Result<Option<Value>> {
    if !is_owner(&auth.principal, auth.caps, &auth.host) {
        return Ok(None);
    }
    let Some(receipt) = db.paired_agent_request_for_run(run_id)? else {
        return Ok(None);
    };
    let run = db.swarm_run(run_id)?;
    if run.status.is_terminal() {
        return Ok(None);
    }
    let can_dispatch = run.status == SwarmRunStatus::Running
        && auth
            .principal
            .check(
                auth.host.policy.as_ref(),
                "workspace.swarm.node.request",
                &json!({"swarmId":run.swarm_id, "runId":run.id, "operation":{"action":"dispatch"}}),
            )
            .is_ok()
        && db
            .swarm_attempts(run_id)?
            .iter()
            .any(|attempt| attempt.status == "queued")
        && check_live(db, &auth.host, &receipt, Utc::now()).is_ok();
    Ok(Some(json!({
        "sourceHostId":receipt.request.source_host_id,
        "deviceId":receipt.request.device_id,
        "canDispatch":can_dispatch,
    })))
}

fn reply(claim: &Claim, id: Option<&str>, status: &str, spend: Option<u64>) -> Value {
    json!({
        "workspaceId":claim.workspace_id,"swarmId":claim.swarm_id,"binding":claim.binding,
        "sourceHostId":claim.source_host_id,"runId":claim.run_id,"attemptId":claim.attempt_id,
        "workerId":claim.worker_id,"requestId":id,"status":status,"spentCents":spend,
    })
}

fn status(db: &Store, claim: &Claim, run: &SwarmRun, reserved: u64) -> Result<Value> {
    let outcome = match run.status {
        SwarmRunStatus::Completed if run.spent_cents <= reserved => "completed",
        SwarmRunStatus::Completed | SwarmRunStatus::Failed => "failed",
        SwarmRunStatus::Canceled => "canceled",
        SwarmRunStatus::Running | SwarmRunStatus::Paused => {
            if db
                .swarm_attempts(&run.id)?
                .iter()
                .any(|attempt| attempt.started_at.is_some())
            {
                "running"
            } else {
                "pending"
            }
        }
        SwarmRunStatus::Draft | SwarmRunStatus::Queued => "pending",
    };
    let spend = run
        .status
        .is_terminal()
        .then(|| run.spent_cents.min(reserved));
    Ok(reply(claim, Some(&run.id), outcome, spend))
}

pub(crate) async fn request(
    host: &Arc<Host>,
    principal: &Principal,
    request: &Value,
) -> Result<Value> {
    pilsner_host_links::Operation::paired_agent(request.clone())?;
    let host = Arc::clone(host);
    let principal = principal.clone();
    let request = request.clone();
    let db = host.db.clone();
    db.call(move |db| {
        let now = Utc::now();
        if request["action"] == "catalog" {
            return catalog(db, &host, &principal, now);
        }
        let claim: Claim = serde_json::from_value(request)?;
        let offer = lookup(db, &host, &principal, &claim.swarm_id, now)?;
        let request = to_request(&host, &claim, &offer, now)?;
        if claim.action == "cancel" {
            principal.check(
                host.policy.as_ref(),
                "workspace.swarm.control.request",
                &json!({
                    "action":"cancel","workspaceId":offer.workspace.id,"swarmId":offer.graph.id,
                }),
            )?;
        }
        let existing =
            db.paired_agent_request(&request.swarm_id, &request.device_id, &request.request_id)?;
        if let Some(receipt) = existing {
            ensure!(receipt.request == request, "{UNAVAILABLE}");
            let Some(id) = receipt.run_id.as_deref() else {
                return Ok(reply(&claim, None, "canceled", Some(0)));
            };
            db.refresh_swarm_deadline(&request.swarm_id, &now.to_rfc3339())?;
            let mut run = db.swarm_run(id)?;
            ensure!(run.swarm_id == request.swarm_id, "{UNAVAILABLE}");
            if claim.action == "cancel" && !run.status.is_terminal() {
                run = db.control_swarm(
                    &run.id,
                    SwarmControl::Cancel,
                    run.revision,
                    &SwarmActor {
                        id: offer.grant.subject_id.clone(),
                        role: offer.grant.role,
                    },
                    &now.to_rfc3339(),
                )?;
            }
            check_live(db, &host, &receipt, Utc::now())?;
            return status(db, &claim, &run, request.reserved_cents);
        }
        match claim.action.as_str() {
            "status" => Ok(reply(&claim, None, "missing", None)),
            "cancel" => {
                db.cancel_unstarted_paired_agent_request(&request, &now.to_rfc3339())?;
                Ok(reply(&claim, None, "canceled", Some(0)))
            }
            "launch" => {
                let run = db.start_paired_agent_request(&request, &now.to_rfc3339())?;
                authorize_work(db, &host, &run.id)?;
                status(db, &claim, &run, request.reserved_cents)
            }
            _ => anyhow::bail!("{UNAVAILABLE}"),
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!(UNAVAILABLE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::collaboration::CollaborationRole;

    #[test]
    fn live_device_editor_is_required_at_publication_time() -> Result<()> {
        let now = DateTime::parse_from_rfc3339("2026-12-30T12:00:00Z")?.with_timezone(&Utc);
        let mut grant = WorkspaceMembership {
            id: "grant".into(),
            workspace_id: "ws".into(),
            subject_id: "device".into(),
            subject_kind: CollaborationSubjectKind::Device,
            role: CollaborationRole::Editor,
            revision: 1,
            created_at: now.to_rfc3339(),
            updated_at: now.to_rfc3339(),
            expires_at: Some((now + chrono::Duration::seconds(1)).to_rfc3339()),
            revoked: false,
        };
        valid_membership(&grant, now)?;
        assert!(valid_membership(&grant, now + chrono::Duration::seconds(1)).is_err());
        grant.role = CollaborationRole::Viewer;
        assert!(valid_membership(&grant, now).is_err());
        grant.role = CollaborationRole::Admin;
        valid_membership(&grant, now)?;
        grant.revoked = true;
        assert!(valid_membership(&grant, now).is_err());
        grant.revoked = false;
        grant.subject_kind = CollaborationSubjectKind::Person;
        assert!(valid_membership(&grant, now).is_err());
        Ok(())
    }

    #[test]
    fn opaque_request_key_cannot_be_rebound_by_changing_worker() -> Result<()> {
        let mut claim: Claim = serde_json::from_value(json!({"action":"launch",
            "workspaceId":"ws","swarmId":"swarm","binding":"a".repeat(64),"sourceHostId":"source",
            "runId":"run","attemptId":"attempt","workerId":"worker","deadlineAt":"2026-12-30T12:00:00Z"}))?;
        let key = receipt_key(&claim)?;
        claim.worker_id = "new-worker".into();
        assert_eq!(key, receipt_key(&claim)?);
        claim.attempt_id = "different-attempt".into();
        assert_ne!(key, receipt_key(&claim)?);
        Ok(())
    }
}
