//! Authorize GUI actions against the persisted workspace, then admit them on
//! the database actor. A dropped socket must not orphan an accepted dispatch.
use super::{Host, RequestCapabilities, collaboration_actor_id, experiments, swarm_agent};
use crate::access::{Origin, Principal, SwarmRecheck, SwarmRedemption};
use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use pilsner_domain::{collaboration::CollaborationRole, swarm::*};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::ops::ControlFlow::{self, Break, Continue};
use std::{sync::Arc, time::Duration};

mod draft;
mod execution;
#[cfg(unix)]
pub(super) mod hub_measurement;
mod measurement;
pub(super) use measurement::{managed_hub_source, managed_research_source, managed_source};
pub(crate) mod paired_agent;
pub(crate) mod schedule;
pub(crate) use measurement::recover_measurements;

fn field<'a>(body: &'a Value, key: &str, limit: usize) -> Result<&'a str> {
    body[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= limit && !s.contains('\0'))
        .with_context(|| format!("missing or invalid {key}"))
}

fn revision(body: &Value, key: &str) -> Result<i64> {
    body[key]
        .as_i64()
        .filter(|n| (1..=9_007_199_254_740_991).contains(n))
        .with_context(|| format!("missing or invalid {key}; refresh the swarm"))
}

#[derive(Clone)]
struct Authority {
    host: Arc<Host>,
    principal: Principal,
    caps: RequestCapabilities,
}

impl Authority {
    fn preview_admin(
        &self,
        actor: &SwarmActor,
        method: &str,
        scope: &Value,
    ) -> Result<Option<String>> {
        ensure!(
            actor.role.can_manage_members()
                && !matches!(self.principal.origin, Origin::Device | Origin::Password),
            "swarm administration requires a workspace admin"
        );
        self.host.policy.swarm_approval_scope(
            self.principal.origin,
            self.principal.session.as_deref(),
            method,
            scope,
        )
    }

    fn reassign(&self, scope: &Value) -> Result<()> {
        ensure!(
            self.caps.local_owner && !self.host.remote_listener && self.principal.session.is_none(),
            "swarm reassignment requires the authenticated local owner"
        );
        self.principal.check(
            self.host.policy.as_ref(),
            "workspace.swarm.node.reassign",
            scope,
        )
    }

    fn authorize(&self, db: &Store, workspace: &str, body: &Value) -> Result<SwarmActor> {
        let ws = db.workspace(workspace)?;
        ensure!(!ws.archived, "swarm workspace is archived");
        if self.principal.origin == crate::access::Origin::Device {
            experiments::check_paired_workspace(db, &self.host, &self.principal, body, &ws)?;
        }
        let mut scoped = body.clone();
        scoped["workspaceId"] = json!(ws.id);
        self.principal.check(
            self.host.policy.as_ref(),
            "workspace.get",
            &json!({"id":ws.id, "workspaceId":ws.id, "cwd":ws.cwd, "projectId":ws.project_id}),
        )?;
        let id = collaboration_actor_id(&self.principal, self.caps)?;
        let role = if self.caps.local_owner {
            CollaborationRole::Admin
        } else {
            let member = db
                .collaboration_membership(workspace, &id)?
                .context("workspace membership required")?;
            ensure!(!member.revoked, "workspace membership revoked");
            if let Some(until) = member.expires_at {
                ensure!(
                    chrono::DateTime::parse_from_rfc3339(&until)? > Utc::now(),
                    "workspace membership expired"
                );
            }
            member.role
        };
        let actor = SwarmActor { id, role };
        let method = field(body, "type", 96)?;
        if is_admin_change(body) {
            // Check current access even for a replay. Only a new, validated
            // mutation may consume an approval, inside the storage writer.
            scoped.as_object_mut().unwrap().remove("approval");
            self.preview_admin(&actor, method, &scoped)?;
        } else {
            self.principal
                .check(self.host.policy.as_ref(), method, &scoped)?;
        }
        Ok(actor)
    }
}

pub(super) fn is_admin_change(body: &Value) -> bool {
    body["type"] == "workspace.swarm.policy.update.request"
        || (body["type"] == "workspace.swarm.node.request"
            && body["operation"]["action"] == "override")
}

fn validate_approval(body: &Value) -> Result<()> {
    ensure!(
        body["operation"].get("approval").is_none(),
        "unexpected nested approval"
    );
    if let Some(value) = body.get("approval") {
        ensure!(
            is_admin_change(body)
                && value.as_str().is_some_and(|code| code.len() == 43
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))),
            "invalid managed approval"
        );
    }
    Ok(())
}

pub(crate) async fn paired_request(
    host: &Arc<Host>,
    principal: &Principal,
    message: &Value,
) -> Result<Value> {
    ensure!(
        principal.origin == crate::access::Origin::Device,
        "paired swarm unavailable"
    );
    pilsner_host_links::Operation::swarm(message.clone())?;
    let mut result = request(host, principal, RequestCapabilities::default(), message).await?;
    result["requestId"] = message["requestId"].clone();
    Ok(super::session_frame(
        &message["type"]
            .as_str()
            .context("missing swarm request")?
            .replace(".request", ".response"),
        result,
    ))
}

pub(super) async fn request(
    host: &Arc<Host>,
    principal: &Principal,
    caps: RequestCapabilities,
    body: &Value,
) -> Result<Value> {
    validate_approval(body)?;
    ensure!(
        !is_admin_change(body) || !matches!(principal.origin, Origin::Device | Origin::Password),
        "swarm administration requires a workspace admin"
    );
    if principal.origin == crate::access::Origin::Device
        && (body["type"] == "workspace.swarm.node.request"
            || body["type"] == "workspace.swarm.control.request" && body["action"] == "run")
    {
        pilsner_host_links::Operation::swarm(body.clone())?;
    }
    let authority = Authority {
        host: Arc::clone(host),
        principal: principal.clone(),
        caps,
    };
    #[cfg(unix)]
    if body["type"] == "workspace.swarm.hub-target.request"
        || body["type"] == "workspace.swarm.managed-hub-target.request"
    {
        return measurement::hub_catalog(&authority, body).await;
    }
    if body["type"] == "workspace.swarm.destinations.request"
        || body["type"] == "workspace.swarm.research-destinations.request"
    {
        return measurement::destinations(&authority, body).await;
    }
    if body["type"] == "workspace.swarm.measurements.request"
        || body["type"] == "workspace.swarm.agents.request"
        || body["type"] == "workspace.swarm.research-offers.request"
    {
        return measurement::catalog(&authority, body).await;
    }
    // Re-enter with a one-use, in-memory recheck. The second pass resolves
    // membership, receipts and all target revisions again, after the await.
    match apply(&authority, body, None).await? {
        Continue(response) => Ok(response),
        Break(redeem) => {
            let recheck = redeem.await?;
            apply(&authority, body, Some(recheck))
                .await?
                .continue_value()
                .context("approval could not be confirmed")
        }
    }
}

async fn apply(
    authority: &Authority,
    body: &Value,
    recheck: Option<SwarmRecheck>,
) -> Result<ControlFlow<SwarmRedemption, Value>> {
    let host = &authority.host;
    let authority = authority.clone();
    let body = body.clone();
    let runtime = tokio::runtime::Handle::current();
    host.db
        .call(move |db| {
            let message = field(&body, "type", 96)?;
            let now = Utc::now().to_rfc3339();
            match message {
                "workspace.swarm.list.request" => {
                    let workspace = field(&body, "workspaceId", 256)?;
                    authority.authorize(db, workspace, &body)?;
                    let mut swarms = db.list_swarms(workspace)?;
                    if authority.principal.origin == Origin::Device {
                        for graph in &mut swarms {
                            hide_local_instructions(graph);
                        }
                    }
                    return Ok(Continue(
                        json!({"workspaceId":workspace,"swarms":swarms}),
                    ));
                }
                "workspace.swarm.create.request" => {
                    ensure!(authority.principal.origin != crate::access::Origin::Device,
                        "paired devices must use reviewed swarm draft creation");
                    let mut graph: SwarmDefinition =
                        serde_json::from_value(body["definition"].clone())
                            .context("invalid swarm definition")?;
                    let actor = authority.authorize(db, &graph.workspace_id, &body)?;
                    ensure!(actor.role.can_edit(), "swarm creation requires editor role");
                    swarm_agent::check_review_plan(db, &authority.host, &authority.principal, authority.caps.local_owner, &graph)?;
                    for node in graph.nodes.iter().filter(|n| n.topology == SwarmTopology::Hub || n.hub_measurement.is_some()) {
                        #[cfg(unix)]
                        hub_measurement::authorize(db, &authority, &graph.workspace_id, node)?;
                        #[cfg(not(unix))]
                        bail!("Hub measurements require a supported local owner host");
                    }
                    for node in graph.nodes.iter().filter(|node| node.paired_measurement.is_some()) {
                        ensure!(measurement::measurement_owner(&authority, node), "only an authorized local owner can pin a paired destination");
                    }
                    if graph.nodes.iter().any(|node| node.paired_agent.is_some()) {
                        ensure!(measurement::agent_owner(&authority), "only an authorized local owner can pin a paired agent");
                    }
                    graph.owner_id = actor.id;
                    graph.created_at = now.clone();
                    graph.updated_at = now;
                    return Ok(Continue(json!({"swarm":db.create_swarm(&graph)?})));
                }
                "workspace.swarm.draft.request" => {
                    return draft::save(db, &authority, &body, &now).map(Continue);
                }
                _ => {}
            }
            let swarm = field(&body, "swarmId", 256)?;
            let workspace = db.swarm_workspace(swarm)?;
            let actor = authority.authorize(db, &workspace, &body)?;
            if message == "workspace.swarm.inspect.request" {
                let mut response = inspect(db, swarm, &body, &now, &authority)?;
                if let Some(digest) = schedule::digest(db, &authority, swarm) {
                    response["scheduleDefinitionDigest"] = digest;
                }
                admin_controls(db, &authority, &actor, &workspace, swarm, &mut response);
                if let Some(review) = body.get("adminReview") {
                    response["approvalResource"] = json!(review_change(
                        &authority, &actor, &workspace, swarm, &response, review,
                    )?);
                }
                response["parentReviewVersion"] = json!(1);
                let mut eligible = Vec::new();
                if actor.role.can_edit()
                    && let Some(run) = response["runId"].as_str()
                    && db.swarm_run_definition(run)?.is_some()
                {
                    for node in db.retryable_swarm_nodes(run)? {
                        let scope = json!({
                            "type":"workspace.swarm.control.request", "swarmId":swarm,
                            "runId":run, "nodeId":node, "action":"retry",
                        });
                        if authority.authorize(db, &workspace, &scope).is_ok() {
                            eligible.push(node);
                        }
                    }
                }
                response["retryableNodeIds"] = json!(eligible);
                let directory = measurement::is_owner(&authority);
                let research_source = managed_research_source(&authority.host, &authority.principal, authority.caps.local_owner)
                    || managed_hub_source(&authority.host, &authority.principal, authority.caps.local_owner);
                let source = directory || managed_source(&authority.host, &authority.principal, authority.caps.local_owner);
                if directory || (authority.caps.local_owner && authority.principal.origin == Origin::ManagedLocal) {
                    let policy = db.swarm_policy(swarm)?;
                    let graph = db.swarm_definition(swarm)?;
                    let mut draft = policy.clone();
                    if let Ok(step) = graph.paired_agent_offer_node() {
                        draft.provider_allowlist = step.provider.iter().cloned().collect();
                        draft.host_allowlist = vec![authority.host.server_id.clone()];
                    }
                    response["canOfferPairedAgent"] = json!(paired_agent::owner_can_offer(
                        db, &authority, &graph, &draft,
                    ));
                    if directory {
                        response["canOfferPairedDraft"] = json!(draft::owner_can_offer(
                            db, &authority, &workspace, swarm, &policy,
                        ));
                    }
                    if (source || research_source) && let Some(run)=response["runId"].as_str().map(str::to_owned) {
                        if source {
                            let agents = db.paired_agent_states(&run)?;
                            if !agents.is_empty() {
                                response["pairedAgentStates"]=json!(agents);
                            }
                        }
                        if directory || research_source {
                            let measurements=db.paired_measurement_states(&run)?;
                            if !measurements.is_empty() {
                                response["pairedMeasurementStates"]=json!(measurements);
                            }
                        }
                    }
                }
                if source {
                    response["dispatchableAttemptIds"] = json!(dispatchable_attempts(
                        db, &authority, &workspace, swarm, &response,
                    )?);
                }
                #[cfg(unix)]
                if !source && super::hub_pickup::available(&authority.host, &authority.principal, authority.caps.local_owner) {
                    response["dispatchableAttemptIds"] = json!(dispatchable_attempts(
                        db, &authority, &workspace, swarm, &response,
                    )?);
                }
                if authority.principal.origin == crate::access::Origin::Device {
                    if let Ok(offer) = draft::offer(db, &authority, &workspace, swarm) {
                        response["pairedDraft"] = offer;
                    }
                    if let Some(selected) = response["runId"].as_str()
                        && let Some(run) = response["runs"].as_array()
                            .and_then(|runs| runs.iter().find(|row| row["id"] == selected))
                    {
                        let scope = json!({
                            "type":"workspace.swarm.handoffs.request","workspaceId":workspace,
                            "swarmId":swarm,"runId":selected,"expectedRunRevision":run["revision"],
                        });
                        if authority.authorize(db, &workspace, &scope).is_ok() {
                            response["pairedSwarmHandoffs"] = json!(1);
                        }
                    }
                    response["dispatchableAttemptIds"] = json!(dispatchable_attempts(
                        db, &authority, &workspace, swarm, &response,
                    )?);
                    if let Ok((definition, digest)) = paired_run_template(db, &authority, swarm, &workspace) {
                        let scope = json!({
                            "type":"workspace.swarm.control.request","swarmId":swarm,"action":"run",
                            "targetHostId":authority.host.server_id,"expectedDefinitionDigest":digest,
                            "expectedPolicyRevision":response["policyRevision"],
                        });
                        if authority.authorize(db, &workspace, &scope).is_ok() {
                            response["pairedRunDefinition"] = json!(definition);
                            response["pairedRunDefinitionDigest"] = json!(digest);
                        }
                    }
                }
                let incoming = response["runId"].as_str().map(|run| paired_agent::incoming(db, &authority, run)).transpose()?.flatten();
                if let Some(incoming) = incoming {
                    response["incomingPairedAgent"] = incoming;
                } else if !swarm.starts_with("swarm_review_") && authority
                    .reassign(
                        &json!({"swarmId":swarm,"workspaceId":workspace,"runId":response["runId"]}),
                    )
                    .is_ok()
                {
                    response["canReassign"] = json!(true);
                }
                return Ok(Continue(response));
            }
            ensure!(actor.role.can_edit(), "swarm actions require editor role");
            if authority.principal.origin == crate::access::Origin::Device
                && message == "workspace.swarm.control.request"
                && body["action"] == "run"
            {
                ensure!(body["targetHostId"] == authority.host.server_id, "swarm destination does not match this connection");
                ensure!(
                    revision(&body, "expectedPolicyRevision")? == db.swarm_policy_revision(swarm)?,
                    "swarm policy revision is stale"
                );
                ensure!(
                    body["expectedDefinitionDigest"] == paired_run_template(db, &authority, swarm, &workspace)?.1,
                    "swarm definition changed; refresh before starting"
                );
            }
            if message == "workspace.swarm.node.request"
                && body["operation"]["action"] == "reassign"
            {
                let mut scope = body.clone();
                scope["workspaceId"] = json!(workspace);
                authority.reassign(&scope)?;
            }
            let key = field(
                &body,
                if body.get("idempotencyKey").is_some() {
                    "idempotencyKey"
                } else {
                    "requestId"
                },
                128,
            )?;
            if let Some(receipt) = db.swarm_command_reply(swarm, &actor.id, key, &body)? {
                if authority.principal.origin == crate::access::Origin::Device
                    && message == "workspace.swarm.node.request"
                {
                    let attempt = field(&body, "attemptId", 256)?;
                    let issuer = authority.host.pairing_issuer.borrow().clone();
                    experiments::check_swarm_dispatch_grant(
                        db,
                        issuer.as_deref(),
                        &db.workspace(&workspace)?,
                        &format!("exprun_swarm_{attempt}"),
                    )?;
                }
                return Ok(Continue(receipt));
            }
            let current = db.swarm_policy_revision(swarm)?;
            let policy = if message == "workspace.swarm.control.request"
                && body["action"] == "run"
                && current == 1
                && body.get("expectedPolicyRevision").is_none()
            {
                1
            } else {
                revision(&body, "expectedPolicyRevision")?
            };
            ensure!(policy == current, "swarm policy revision is stale");
            let command = Command {
                swarm,
                workspace: &workspace,
                body: &body,
                actor: &actor,
                authority: &authority,
                policy,
                now: &now,
            };
            let mut launch = None;
            let reply = match message {
                "workspace.swarm.control.request" => command.control(db, key)?,
                "workspace.swarm.policy.update.request" => {
                    ensure!(
                        actor.role.can_manage_members(),
                        "only workspace admins can change swarm guardrails"
                    );
                    let proposed: SwarmPolicy = serde_json::from_value(body["policy"].clone())?;
                    let previous = db.swarm_policy(swarm)?;
                    if proposed.allow_paired_agent_requests {
                        ensure!(paired_agent::owner_can_offer(db, &authority, &db.swarm_definition(swarm)?, &proposed),
                            "only the destination owner can offer an eligible local agent workflow");
                    }
                    if proposed.allow_paired_draft_creation && !previous.allow_paired_draft_creation {
                        ensure!(measurement::is_owner(&authority)
                            && proposed.host_allowlist.contains(&authority.host.server_id)
                            && draft::owner_can_offer(db, &authority, &workspace, swarm, &proposed),
                            "paired draft creation requires an eligible measurement and its local owner");
                    }
                    ensure!(!proposed.allow_paired_draft_creation
                        || proposed.host_allowlist.contains(&authority.host.server_id),
                        "turn off paired draft creation before removing this host");
                    let revision = match db.update_swarm_policy_authorized(
                        swarm, &proposed, policy, &actor, &now, || command.admit_admin(recheck),
                    )? {
                        Break(deferred) => return Ok(Break(deferred)),
                        Continue(revision) => revision,
                    };
                    json!({"swarmId":swarm,"policy":proposed,"policyRevision":revision})
                }
                "workspace.swarm.approval.decide.request" => command.approval(db)?,
                "workspace.swarm.node.request" => match command.node(db, &mut launch, recheck)? {
                    Break(deferred) => return Ok(Break(deferred)),
                    Continue(reply) => reply,
                },
                _ => bail!("unsupported swarm request"),
            };
            let saved = db.save_swarm_command_reply(swarm, &actor.id, key, &body, &reply);
            if let Some(job) = launch {
                runtime.spawn(job.execute(authority));
            }
            saved?;
            Ok(Continue(reply))
        })
        .await
}

fn paired_run_template(
    db: &Store,
    authority: &Authority,
    swarm: &str,
    workspace: &str,
) -> Result<(SwarmDefinition, String)> {
    let graph = db.swarm_definition(swarm)?;
    let policy = db.swarm_policy(swarm)?;
    ensure!(
        policy.allow_paired_run_creation
            && graph.owner_id == "local-owner"
            && !graph.nodes.is_empty(),
        "paired run creation requires an opted-in host-owned experiment swarm"
    );
    for node in &graph.nodes {
        execution::authorize_paired_target(db, authority, node, &policy, workspace)?;
    }
    let digest = Store::swarm_definition_digest(&graph)?;
    Ok((graph, digest))
}

fn dispatchable_attempts(
    db: &Store,
    authority: &Authority,
    workspace: &str,
    swarm: &str,
    snapshot: &Value,
) -> Result<Vec<String>> {
    let Some(run) = snapshot["runId"].as_str() else {
        return Ok(Vec::new());
    };
    let Some(graph) = db.swarm_run_definition(run)? else {
        return Ok(Vec::new());
    };
    let Some(selected) = snapshot["runs"]
        .as_array()
        .and_then(|runs| runs.iter().find(|item| item["id"] == run))
    else {
        return Ok(Vec::new());
    };
    let policy_revision = revision(snapshot, "policyRevision")?;
    if graph.owner_id != "local-owner"
        || selected["status"] != "running"
        || db.swarm_run_policy_revision(run)? != policy_revision
    {
        return Ok(Vec::new());
    }
    let policy = db.swarm_policy(swarm)?;
    let mut eligible = Vec::new();
    for attempt in db
        .swarm_attempts(run)?
        .into_iter()
        .filter(|item| item.status == "queued")
    {
        let Some(node) = graph.nodes.iter().find(|node| node.id == attempt.node_id) else {
            continue;
        };
        let scope = json!({
            "type":"workspace.swarm.node.request","swarmId":swarm,"runId":run,
            "nodeId":node.id,"attemptId":attempt.id,"operation":{"action":"dispatch"},
            "expectedRunRevision":selected["revision"],"expectedPolicyRevision":policy_revision,
        });
        let eligible_target = if node.is_paired_hub_measurement() {
            measurement::admit(authority, node, &policy)
        } else if node.topology == SwarmTopology::Hub {
            #[cfg(unix)]
            {
                policy
                    .admit_node(node)
                    .and_then(|_| hub_measurement::ready(db, authority, workspace, node))
            }
            #[cfg(not(unix))]
            {
                continue;
            }
        } else if authority.principal.origin == crate::access::Origin::Device {
            execution::authorize_paired_target(db, authority, node, &policy, workspace)
        } else {
            measurement::admit(authority, node, &policy)
        };
        if authority.authorize(db, workspace, &scope).is_ok() && eligible_target.is_ok() {
            eligible.push(attempt.id);
        }
    }
    Ok(eligible)
}

fn admin_controls(
    db: &Store,
    authority: &Authority,
    actor: &SwarmActor,
    workspace: &str,
    swarm: &str,
    response: &mut Value,
) {
    let policy = authority.preview_admin(
        actor, "workspace.swarm.policy.update.request",
        &json!({"workspaceId":workspace,"swarmId":swarm,"expectedPolicyRevision":response["policyRevision"]}),
    ).ok();
    response["canManagePolicy"] = json!(policy.is_some());
    response["policyApprovalRequired"] = json!(policy.flatten().is_some());
    let Some(run) = response["runId"].as_str().map(str::to_owned) else {
        return;
    };
    let Some(evaluations) = response["evaluations"].as_array_mut() else {
        return;
    };
    if evaluations.is_empty() {
        return;
    }
    let eligible = db
        .swarm_policy_revision(swarm)
        .and_then(|rev| db.reviewable_swarm_attempts(&run, rev, actor))
        .unwrap_or_default();
    for item in evaluations {
        item["canOverride"] = json!(false);
        if item["blocking"] != true
            || item["passed"] != false
            || item["overridden"] != false
            || item["runId"] != run
            || !item["attemptId"]
                .as_str()
                .is_some_and(|id| eligible.contains(id))
        {
            continue;
        }
        let scope = json!({
            "workspaceId":workspace, "swarmId":swarm, "runId":run,
            "nodeId":item["nodeId"], "attemptId":item["attemptId"],
            "operation":{"action":"override","evaluationId":item["id"]},
        });
        if let Ok(required) = authority.preview_admin(actor, "workspace.swarm.node.request", &scope)
        {
            item["canOverride"] = json!(true);
            item["approvalRequired"] = json!(required.is_some());
        }
    }
}

fn review_change(
    authority: &Authority,
    actor: &SwarmActor,
    workspace: &str,
    swarm: &str,
    snapshot: &Value,
    review: &Value,
) -> Result<String> {
    let policy = revision(review, "expectedPolicyRevision")?;
    ensure!(
        snapshot["policyRevision"] == policy,
        "swarm policy revision is stale"
    );
    let (method, mut target) = match field(review, "action", 16)? {
        "policy" => {
            ensure!(
                snapshot["policyApprovalRequired"] == true
                    && !snapshot["runs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|run| matches!(
                            run["status"].as_str(),
                            Some("queued" | "running" | "paused")
                        )),
                "policy review unavailable"
            );
            let proposed: SwarmPolicy = serde_json::from_value(review["policy"].clone())?;
            proposed.validate()?;
            (
                "workspace.swarm.policy.update.request",
                json!({"policy":proposed}),
            )
        }
        "override" => {
            let run = field(review, "runId", 256)?;
            let expected = revision(review, "expectedRunRevision")?;
            ensure!(
                snapshot["runId"] == run
                    && snapshot["runs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|row| row["id"] == run && row["revision"] == expected),
                "swarm run revision is stale"
            );
            let evaluation = field(review, "evaluationId", 256)?;
            let item = snapshot["evaluations"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| {
                    row["id"] == evaluation
                        && row["canOverride"] == true
                        && row["approvalRequired"] == true
                })
                .context("evaluation review unavailable")?;
            (
                "workspace.swarm.node.request",
                json!({
                    "runId":run,"expectedRunRevision":expected,"attemptId":item["attemptId"],"nodeId":item["nodeId"],
                    "operation":{"action":"override","evaluationId":evaluation,"reason":field(review, "reason", 2000)?}
                }),
            )
        }
        _ => bail!("unsupported approval review"),
    };
    target["workspaceId"] = json!(workspace);
    target["swarmId"] = json!(swarm);
    target["expectedPolicyRevision"] = json!(policy);
    authority
        .preview_admin(actor, method, &target)?
        .context("managed approval unavailable")
}

fn hide_local_instructions(graph: &mut SwarmDefinition) {
    graph.read_only_review = None;
    for node in &mut graph.nodes {
        node.prompt = None;
    }
}

fn inspect(
    db: &mut Store,
    swarm: &str,
    body: &Value,
    now: &str,
    authority: &Authority,
) -> Result<Value> {
    let origin = authority.principal.origin;
    db.refresh_swarm_deadline(swarm, now)?;
    let runs = db.swarm_runs(swarm)?;
    let run = if body.get("runId").is_some() {
        let selected = field(body, "runId", 256)?;
        Some(
            runs.iter()
                .find(|r| r.id == selected)
                .context("run does not belong to this swarm")?,
        )
    } else {
        runs.first()
    };
    let id = run.map(|r| r.id.as_str());
    let definition = if let Some(id) = id {
        db.swarm_run_definition(id)?
    } else {
        None
    };
    let mut definition = definition
        .map(Ok)
        .unwrap_or_else(|| db.swarm_definition(swarm))?;
    if origin == Origin::Device {
        hide_local_instructions(&mut definition);
    }
    let mut response = json!({
        "swarm":definition, "runs":runs, "runId":id,
        "policyRevision":db.swarm_policy_revision(swarm)?, "policy":db.swarm_policy(swarm)?,
        "attempts":[],"approvals":[],"evaluations":[],"artifacts":[]
    });
    if let Some(id) = id {
        let attempts = db.swarm_attempts(id)?;
        response["attempts"] = json!(attempts);
        if authority.caps.local_owner
            && matches!(origin, Origin::Local | Origin::ManagedLocal)
            && !authority.host.remote_listener
        {
            for (index, attempt) in attempts.iter().enumerate() {
                if attempt.status != "completed" {
                    continue;
                }
                let Some(node) = definition.nodes.iter().find(|node| {
                    node.id == attempt.node_id
                        && node.kind == SwarmNodeKind::Review
                        && node.topology == SwarmTopology::Local
                        && !node.is_paired_placement()
                }) else {
                    continue;
                };
                let Some(agent) = node.agent_id.as_deref() else {
                    continue;
                };
                let Ok(record) = db.agent(agent) else {
                    continue;
                };
                if record.workspace_id != definition.workspace_id
                    || record.archived
                    || swarm_agent::check_scope(
                        db,
                        &authority.host,
                        &authority.principal,
                        &record,
                        "fetch_agent_timeline_request",
                        None,
                    )
                    .is_err()
                {
                    continue;
                }
                if let Some((reviewer, text)) = db.local_swarm_review(
                    &definition.workspace_id,
                    id,
                    &node.id,
                    &attempt.id,
                    agent,
                )? && node.provider.as_deref() == Some(&reviewer.provider)
                {
                    response["attempts"][index]["reviewer"] = json!(reviewer);
                    response["attempts"][index]["reviewerEvidence"] = json!(text);
                }
            }
        }
        let mut approvals = db.swarm_approvals(id)?;
        if origin == Origin::Device {
            // The frozen approval scope carries its own copy of the local instructions.
            for approval in &mut approvals {
                let mut scope = serde_json::from_str::<serde_json::Map<String, Value>>(
                    &approval.requested_scope,
                )
                .unwrap_or_default();
                scope.retain(|field, _| {
                    matches!(
                        field.as_str(),
                        "nodeId"
                            | "attemptId"
                            | "policyRevision"
                            | "topology"
                            | "hostId"
                            | "agentId"
                            | "provider"
                            | "experimentId"
                            | "kind"
                            | "reservedCents"
                    )
                });
                approval.requested_scope = serde_json::to_string(&scope)?;
            }
        }
        response["approvals"] = json!(approvals);
        let (artifacts, evaluations) = db.swarm_evidence(id)?;
        response["artifacts"] = Value::Array(artifacts);
        response["evaluations"] = Value::Array(evaluations);
    }
    Ok(response)
}

struct Command<'a> {
    swarm: &'a str,
    workspace: &'a str,
    body: &'a Value,
    actor: &'a SwarmActor,
    authority: &'a Authority,
    policy: i64,
    now: &'a str,
}

impl Command<'_> {
    fn admit_admin(&self, recheck: Option<SwarmRecheck>) -> Result<ControlFlow<SwarmRedemption>> {
        ensure!(
            is_admin_change(self.body),
            "expected swarm administration action"
        );
        let mut scoped = self.body.clone();
        scoped["workspaceId"] = json!(self.workspace);
        if scoped["type"] == "workspace.swarm.policy.update.request" {
            scoped["policy"] = json!(serde_json::from_value::<SwarmPolicy>(
                scoped["policy"].clone()
            )?);
        }
        if let Some(confirm) = recheck {
            confirm(&scoped)?;
            return Ok(Continue(()));
        }
        let principal = &self.authority.principal;
        let redemption = Arc::clone(&self.authority.host.policy).admit_swarm_change(
            principal.origin,
            principal.session.as_deref(),
            field(self.body, "type", 96)?,
            &scoped,
        )?;
        Ok(redemption.map_or(Continue(()), Break))
    }

    fn selected(&self, db: &Store) -> Result<SwarmRun> {
        let id = field(self.body, "runId", 256)?;
        let run = db
            .swarm_runs(self.swarm)?
            .into_iter()
            .find(|r| r.id == id)
            .context("run does not belong to this swarm")?;
        ensure!(
            run.revision == revision(self.body, "expectedRunRevision")?,
            "swarm run revision is stale"
        );
        ensure!(
            db.swarm_run_policy_revision(id)? == self.policy,
            "swarm policy revision is stale"
        );
        Ok(run)
    }

    fn control(&self, db: &mut Store, key: &str) -> Result<Value> {
        let action = field(self.body, "action", 32)?;
        let run = if action == "run" {
            ensure!(
                self.body.get("runId").is_none() && self.body.get("nodeId").is_none(),
                "invalid new run scope"
            );
            let digest = if self.authority.principal.origin == crate::access::Origin::Device {
                Some(field(self.body, "expectedDefinitionDigest", 64)?)
            } else {
                None
            };
            if self.swarm.starts_with("swarm_review_") {
                let graph = db.swarm_definition(self.swarm)?;
                swarm_agent::check_review_plan(
                    db,
                    &self.authority.host,
                    &self.authority.principal,
                    self.authority.caps.local_owner,
                    &graph,
                )?;
            }
            db.start_swarm_bound(self.swarm, self.actor, key, self.policy, self.now, digest)?
        } else {
            let current = self.selected(db)?;
            let operation = match action {
                "pause" => SwarmControl::Pause,
                "resume" => SwarmControl::Resume,
                "cancel" | "emergencyStop" => SwarmControl::Cancel,
                "retry" => SwarmControl::Retry {
                    node_id: field(self.body, "nodeId", 256)?.to_owned(),
                },
                _ => bail!("invalid swarm action"),
            };
            db.control_swarm(
                &current.id,
                operation,
                current.revision,
                self.actor,
                self.now,
            )?
        };
        Ok(
            json!({"swarmId":self.swarm,"accepted":true,"status":run.status,"runId":run.id,
            "revision":run.revision,"policyRevision":self.policy}),
        )
    }

    fn approval(&self, db: &mut Store) -> Result<Value> {
        let run = self.selected(db)?;
        let id = field(self.body, "approvalId", 256)?;
        let node = field(self.body, "nodeId", 256)?;
        let pending = db
            .swarm_approvals(&run.id)?
            .into_iter()
            .find(|a| a.id == id && a.node_id == node && a.status == "pending")
            .context("approval does not match the selected pending action")?;
        ensure!(
            chrono::DateTime::parse_from_rfc3339(&pending.expires_at)? > Utc::now(),
            "swarm approval expired"
        );
        let approve = match self.body["decision"].as_str() {
            Some("approved") => true,
            Some("rejected") => false,
            _ => bail!("invalid approval decision"),
        };
        db.decide_swarm_approval_scoped(
            id,
            self.policy,
            approve,
            self.actor,
            field(self.body, "reason", 2000)?,
            self.now,
        )?;
        Ok(json!({"approvalId":id,"decision":self.body["decision"]}))
    }

    fn node(
        &self,
        db: &mut Store,
        launch: &mut Option<execution::Job>,
        recheck: Option<SwarmRecheck>,
    ) -> Result<ControlFlow<SwarmRedemption, Value>> {
        let run = self.selected(db)?;
        let node = field(self.body, "nodeId", 256)?;
        let attempt = field(self.body, "attemptId", 256)?;
        let operation = &self.body["operation"];
        ensure!(
            db.swarm_attempts(&run.id)?
                .iter()
                .any(|a| a.id == attempt && a.node_id == node),
            "attempt does not belong to the selected node and run"
        );
        let updated = match field(operation, "action", 32)? {
            "dispatch" => {
                let job = execution::Job::claim(db, self, &run, node, attempt)?;
                *launch = Some(job);
                db.swarm_runs(self.swarm)?
                    .into_iter()
                    .find(|r| r.id == run.id)
                    .context("missing swarm run")?
            }
            "handoff" => db.handoff_swarm_attempt(
                &run.id,
                &SwarmHumanHandoff {
                    attempt_id: attempt.to_owned(),
                    expected_run_revision: run.revision,
                    expected_policy_revision: self.policy,
                    summary: field(operation, "summary", 4096)?.to_owned(),
                },
                self.actor,
                self.now,
            )?,
            "reassign" => {
                ensure!(
                    operation
                        .as_object()
                        .is_some_and(|fields| fields.len() == 3),
                    "invalid reassignment operation"
                );
                let agent_id = field(operation, "agentId", 256)?;
                let definition = db
                    .swarm_run_definition(&run.id)?
                    .context("swarm run has no frozen definition")?;
                let target = definition
                    .nodes
                    .iter()
                    .find(|target| target.id == node)
                    .context("unknown swarm node")?;
                let host = &self.authority.host;
                ensure!(
                    target
                        .host_id
                        .as_deref()
                        .is_none_or(|id| id == host.server_id),
                    "swarm agent must run on the local host"
                );
                let workspace = db.workspace(&definition.workspace_id)?;
                let agent = db.agent(agent_id)?;
                ensure!(
                    agent.workspace_id == workspace.id && !agent.archived,
                    "replacement agent must be active in the same workspace"
                );
                let mut scope = json!({"id":agent.id,"agentId":agent.id,"workspaceId":workspace.id,"projectId":workspace.project_id,
                    "cwd":workspace.cwd,"provider":agent.provider});
                let actor = &self.authority.principal;
                actor.check(host.policy.as_ref(), "agent.get", &scope)?;
                scope["prompt"] = json!(target.prompt);
                scope["activeTurnBehavior"] = json!("queue");
                actor.check(host.policy.as_ref(), "send_agent_message_request", &scope)?;
                actor.check(host.policy.as_ref(), "agent.send", &scope)?;
                db.reassign_swarm_attempt(
                    &run.id,
                    &SwarmReassignment {
                        attempt_id: attempt.to_owned(),
                        expected_run_revision: run.revision,
                        expected_policy_revision: self.policy,
                        agent_id: agent_id.to_owned(),
                        reason: field(operation, "reason", 2000)?.to_owned(),
                    },
                    self.actor,
                    self.now,
                )?
            }
            "submitArtifact" => {
                let kind = field(operation, "kind", 32)?;
                ensure!(
                    matches!(
                        kind,
                        "summary" | "diff" | "test" | "log" | "trace" | "evidence"
                    ),
                    "unsupported swarm artifact type"
                );
                db.record_swarm_artifact(
                    attempt,
                    self.policy,
                    self.actor,
                    &SwarmArtifactInput {
                        kind: kind.to_owned(),
                        title: field(operation, "title", 256)?.to_owned(),
                        content: field(operation, "content", 16384)?.to_owned(),
                    },
                    self.now,
                )?
            }
            "decideEvaluation" => db.record_swarm_evaluation(
                attempt,
                self.policy,
                self.actor,
                &SwarmEvaluationInput {
                    rubric: field(operation, "rubric", 256)?.to_owned(),
                    score: None,
                    blocking: true,
                    passed: operation["passed"]
                        .as_bool()
                        .context("expected a pass or fail decision")?,
                    reason: Some(field(operation, "reason", 2000)?.to_owned()),
                },
                self.now,
            )?,
            "override" => match db.override_swarm_evaluation_authorized(
                attempt,
                field(operation, "evaluationId", 256)?,
                self.policy,
                self.actor,
                field(operation, "reason", 2000)?,
                self.now,
                || self.admit_admin(recheck),
            )? {
                Continue(run) => run,
                Break(deferred) => return Ok(Break(deferred)),
            },
            _ => bail!("unsupported swarm node operation"),
        };
        Ok(Continue(
            json!({"swarmId":self.swarm,"runId":run.id,"nodeId":node,"attemptId":attempt,
            "accepted":true,"revision":updated.revision,"policyRevision":self.policy}),
        ))
    }
}
