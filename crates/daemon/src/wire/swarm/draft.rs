//! Build one inert draft from a host-owned source measurement. The device
//! supplies a title and a review receipt, never an executable definition.
use super::{
    Authority, Store, SwarmBudget, SwarmDefinition, SwarmPolicy, SwarmRiskClass, Value, execution,
    field, json, revision,
};
use crate::access::Origin;
use anyhow::{Context, Result, ensure};
use pilsner_domain::experiment::ExperimentDefinition;
use sha2::{Digest, Sha256};

fn source(
    db: &Store,
    host: &str,
    workspace: &str,
    swarm: &str,
    policy: &SwarmPolicy,
) -> Result<(SwarmDefinition, ExperimentDefinition)> {
    let graph = db.swarm_definition(swarm)?;
    let [node] = graph.nodes.as_slice() else {
        anyhow::bail!("paired drafts require a single measurement");
    };
    ensure!(
        graph.owner_id == "local-owner"
            && graph.workspace_id == workspace
            && !graph.evaluator_required
            && node.risk_class.level() <= SwarmRiskClass::R1.level()
            && node.risk_class.level() <= graph.auto_approve_through
            && node.required_artifacts.is_empty()
            && node.paired_measurement.is_none(),
        "paired drafts require a bounded host-owned measurement"
    );
    let experiment = db.experiment(
        node.experiment_id
            .as_deref()
            .context("measurement missing")?,
    )?;
    execution::validate_paired_target(host, node, policy, &experiment, workspace)?;
    ensure!(
        matches!(experiment.baseline_commit.len(), 40 | 64)
            && experiment
                .baseline_commit
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "paired drafts require a full committed input"
    );
    Ok((graph, experiment))
}

pub(super) fn owner_can_offer(
    db: &Store,
    auth: &Authority,
    workspace: &str,
    swarm: &str,
    policy: &SwarmPolicy,
) -> bool {
    let mut permitted = policy.clone();
    if !permitted.host_allowlist.contains(&auth.host.server_id) {
        permitted.host_allowlist.push(auth.host.server_id.clone());
    }
    source(db, &auth.host.server_id, workspace, swarm, &permitted).is_ok()
}

fn digest(value: &impl serde::Serialize) -> Result<String> {
    Ok(base16ct::lower::encode_string(&Sha256::digest(
        serde_json::to_vec(value)?,
    )))
}

fn reviewed_source(
    db: &Store,
    auth: &Authority,
    workspace: &str,
    swarm: &str,
) -> Result<(SwarmDefinition, ExperimentDefinition, i64, String)> {
    let policy = db.swarm_policy(swarm)?;
    ensure!(
        policy.allow_paired_draft_creation,
        "paired draft creation is off"
    );
    let (graph, experiment) = source(db, &auth.host.server_id, workspace, swarm, &policy)?;
    auth.authorize(
        db,
        workspace,
        &json!({
            "type":"workspace.experiment.inspect.request","experimentId":experiment.id,
        }),
    )?;
    let policy_revision = db.swarm_policy_revision(swarm)?;
    let digest = digest(&("paired-swarm-draft-v1", &graph, &experiment))?;
    Ok((graph, experiment, policy_revision, digest))
}

pub(super) fn offer(db: &Store, auth: &Authority, workspace: &str, swarm: &str) -> Result<Value> {
    let (graph, experiment, policy_revision, digest) = reviewed_source(db, auth, workspace, swarm)?;
    let node = &graph.nodes[0];
    let scope = json!({
        "type":"workspace.swarm.draft.request", "sourceSwarmId":swarm,
        "workspaceId":workspace, "targetHostId":auth.host.server_id,
        "expectedPolicyRevision":policy_revision,"expectedDefinitionDigest":digest,
    });
    auth.authorize(db, workspace, &scope)?;
    Ok(json!({
        "version":1, "workspaceId":workspace, "sourceSwarmId":swarm,
        "targetHostId":auth.host.server_id, "policyRevision":policy_revision,
        "definitionDigest":digest, "experimentId":experiment.id, "experimentTitle":experiment.title,
        "nodeId":node.id, "nodeTitle":node.title, "riskClass":node.risk_class,
        "autoApproveThrough":graph.auto_approve_through.min(1), "baselineCommit":experiment.baseline_commit,
        "metric":experiment.evaluator.metric_name,
        "wallClockSeconds":graph.budget.wall_clock_seconds,
    }))
}

pub(super) fn save(db: &mut Store, auth: &Authority, body: &Value, now: &str) -> Result<Value> {
    ensure!(
        auth.principal.origin == Origin::Device,
        "paired swarm draft requires a paired device"
    );
    let workspace = field(body, "workspaceId", 128)?;
    let swarm = field(body, "sourceSwarmId", 128)?;
    let key = field(body, "idempotencyKey", 128)?;
    let title = field(body, "title", 120)?;
    ensure!(
        body["targetHostId"] == auth.host.server_id,
        "swarm draft destination changed"
    );
    let actor = auth.authorize(db, workspace, body)?;
    let (source, _, policy_revision, reviewed_digest) =
        reviewed_source(db, auth, workspace, swarm)?;
    ensure!(
        revision(body, "expectedPolicyRevision")? == policy_revision
            && body["expectedDefinitionDigest"] == reviewed_digest,
        "paired swarm draft review is stale"
    );
    let id = format!(
        "swarm_{}",
        digest(&("paired-swarm-draft-v1", &actor.id, workspace, key))?
    );
    let mut node = source.nodes[0].clone();
    node.max_attempts = 1;
    let graph = SwarmDefinition {
        id,
        read_only_review: None,
        workspace_id: workspace.to_owned(),
        owner_id: actor.id,
        title: title.to_owned(),
        nodes: vec![node],
        budget: SwarmBudget {
            wall_clock_seconds: source.budget.wall_clock_seconds,
            provider_budget_cents: 0,
            max_parallel: 1,
            max_children: 1,
            max_depth: 1,
        },
        auto_approve_through: source.auto_approve_through.min(1),
        evaluator_required: false,
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
    };
    let receipt = json!({
        "version":1, "workspaceId":workspace, "sourceSwarmId":swarm, "targetHostId":auth.host.server_id,
        "definitionDigest":reviewed_digest, "policyRevision":policy_revision,
        "idempotencyKey":key, "title":title,
    });
    let saved = db.create_paired_swarm_draft(&graph, &receipt)?;
    Ok(json!({"receipt":receipt,"swarm":saved}))
}
