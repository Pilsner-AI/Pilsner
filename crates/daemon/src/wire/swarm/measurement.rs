//! Source-side placement. Only a live owner can launch; reconnects inspect
//! the original claim and never repeat a launch or substitute a destination.
use super::{
    Authority, Host, RequestCapabilities, Store, SwarmAttemptResult, SwarmDispatch, SwarmNode,
    SwarmPolicy, Utc, Value, field, json,
};
use crate::access::{Origin, Principal};
use anyhow::{Context, Result, bail, ensure};
use pilsner_host_links::{DeviceRevoked, LinkClient, Operation, OperationRefused, Registry, Scope};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::timeout};

mod agents;
#[cfg(unix)]
mod hub;
#[cfg(unix)]
pub(super) use hub::hub_catalog;

const UNAVAILABLE: &str =
    "Paired workflow unavailable. Check the selected host and workspace grant.";
const CONNECT: Duration = Duration::from_secs(8);
static DISCOVERY: Semaphore = Semaphore::const_new(4);
static LINKS: Semaphore = Semaphore::const_new(24);

pub(super) fn is_owner(auth: &Authority) -> bool {
    super::super::paired_hosts::authorized(&auth.host, &auth.principal, auth.caps.local_owner)
}

pub(in crate::wire) fn managed_source(host: &Host, actor: &Principal, owner: bool) -> bool {
    cfg!(unix)
        && owner
        && !host.remote_listener
        && host.listen.ip().is_loopback()
        && actor.origin == Origin::ManagedLocal
        && actor.session.is_none()
        && !*host.stop.borrow()
        && [
            "connect",
            "workspace.swarm.agents.request",
            "swarm.placement.discover",
        ]
        .into_iter()
        .all(|action| {
            actor
                .check(host.policy.as_ref(), action, &Value::Null)
                .is_ok()
        })
}

pub(super) fn agent_owner(auth: &Authority) -> bool {
    is_owner(auth) || managed_source(&auth.host, &auth.principal, auth.caps.local_owner)
}

pub(in crate::wire) fn managed_research_source(
    host: &Host,
    actor: &Principal,
    owner: bool,
) -> bool {
    managed_measurement_source(host, actor, owner, "research.placement.discover")
}

pub(in crate::wire) fn managed_hub_source(host: &Host, actor: &Principal, owner: bool) -> bool {
    managed_measurement_source(host, actor, owner, "research.hub-placement.discover")
}

fn managed_measurement_source(host: &Host, actor: &Principal, owner: bool, method: &str) -> bool {
    cfg!(unix)
        && owner
        && !host.remote_listener
        && host.listen.ip().is_loopback()
        && actor.origin == Origin::ManagedLocal
        && actor.session.is_none()
        && !*host.stop.borrow()
        && host
            .policy
            .bind(Origin::Local)
            .is_ok_and(|origin| origin == Origin::ManagedLocal)
        && actor
            .check(host.policy.as_ref(), method, &Value::Null)
            .is_ok()
}

fn research_owner(auth: &Authority) -> bool {
    managed_research_source(&auth.host, &auth.principal, auth.caps.local_owner)
}

pub(super) fn measurement_owner(auth: &Authority, node: &SwarmNode) -> bool {
    if node
        .paired_measurement
        .as_ref()
        .is_some_and(|pin| pin.managed)
    {
        if node.hub_measurement.is_some() {
            hub_owner(auth)
        } else {
            research_owner(auth)
        }
    } else {
        is_owner(auth)
    }
}

fn hub_owner(auth: &Authority) -> bool {
    managed_hub_source(&auth.host, &auth.principal, auth.caps.local_owner)
}

async fn check_destinations(auth: &Authority, body: &Value) -> Result<()> {
    let guard = auth.clone();
    let request = body.clone();
    auth.host
        .db
        .call(move |db| {
            let allowed = if request["type"] == "workspace.swarm.research-destinations.request" {
                research_owner(&guard)
            } else {
                managed_source(&guard.host, &guard.principal, guard.caps.local_owner)
            };
            ensure!(allowed, UNAVAILABLE);
            guard.authorize(db, field(&request, "workspaceId", 256)?, &request)?;
            Ok(())
        })
        .await
}

pub(super) async fn destinations(auth: &Authority, body: &Value) -> Result<Value> {
    ensure!(body.as_object().is_some_and(|o| o.len() == 3), UNAVAILABLE);
    field(body, "requestId", 256)?;
    let _slot = DISCOVERY.try_acquire().context(UNAVAILABLE)?;
    check_destinations(auth, body).await?;
    let dir = auth.host.home.join("identities/links");
    let entries = tokio::task::spawn_blocking(move || Registry::interact_destinations(&dir))
        .await?
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let items: Vec<_> = entries
        .into_iter()
        .filter(|(id, _, _)| id != &auth.host.server_id)
        .map(|(id, pin, label)| json!({"serverId":id,"registrationId":pin,"label":label}))
        .collect();
    check_destinations(auth, body).await?;
    Ok(json!({"workspaceId":body["workspaceId"],"items":items}))
}

#[derive(Clone, Copy)]
enum Placement {
    Measurement,
    DiscoverAgents,
    SendAgent,
    DiscoverResearch,
    SendResearch,
    DiscoverHubResearch,
    SendHubResearch,
}

fn placement(node: &SwarmNode) -> Placement {
    if node.paired_agent.is_some() {
        Placement::SendAgent
    } else if node
        .paired_measurement
        .as_ref()
        .is_some_and(|pin| pin.managed)
    {
        if node.hub_measurement.is_some() {
            Placement::SendHubResearch
        } else {
            Placement::SendResearch
        }
    } else {
        Placement::Measurement
    }
}

fn permits(auth: &Authority, server: &str, placement: Placement) -> Result<()> {
    let host = &auth.host;
    ensure!(server != host.server_id, UNAVAILABLE);
    let scope = json!({"serverId":server});
    if matches!(
        placement,
        Placement::DiscoverHubResearch | Placement::SendHubResearch
    ) {
        ensure!(hub_owner(auth), UNAVAILABLE);
        auth.principal.check(
            host.policy.as_ref(),
            if matches!(placement, Placement::SendHubResearch) {
                "research.hub-placement.send"
            } else {
                "research.hub-placement.discover"
            },
            &scope,
        )?;
        return Ok(());
    }
    if matches!(
        placement,
        Placement::DiscoverResearch | Placement::SendResearch
    ) {
        ensure!(research_owner(auth), UNAVAILABLE);
        auth.principal.check(
            host.policy.as_ref(),
            if matches!(placement, Placement::SendResearch) {
                "research.placement.send"
            } else {
                "research.placement.discover"
            },
            &scope,
        )?;
        return Ok(());
    }
    if auth.principal.origin == Origin::ManagedLocal {
        ensure!(
            !matches!(placement, Placement::Measurement)
                && managed_source(host, &auth.principal, auth.caps.local_owner),
            UNAVAILABLE
        );
        if matches!(placement, Placement::SendAgent) {
            auth.principal
                .check(host.policy.as_ref(), "swarm.placement.send", &scope)?;
        }
        return Ok(());
    }
    let recovering = auth.principal.origin == Origin::RecoveryLocal
        && host.policy.startup_recovery()
        && cfg!(unix)
        && !host.remote_listener
        && host.listen.ip().is_loopback()
        && auth.principal.session.is_none()
        && !*host.stop.borrow();
    ensure!(is_owner(auth) || recovering, "{UNAVAILABLE}");
    for action in [
        "connect",
        "host.directory",
        "hosts.list.request",
        "hosts.route.open.request",
        "hosts.route.swarm",
        "hosts.route.experiment",
    ] {
        auth.principal.check(host.policy.as_ref(), action, &scope)?;
    }
    Ok(())
}

pub(super) fn admit(auth: &Authority, node: &SwarmNode, policy: &SwarmPolicy) -> Result<()> {
    policy.admit_node(node)?;
    ensure!(
        (node.paired_measurement.is_some() || node.paired_agent.is_some())
            && policy.host_allowlist.contains(&auth.host.server_id),
        "Allow both workflow hosts before dispatching paired work"
    );
    permits(
        auth,
        node.host_id.as_deref().context(UNAVAILABLE)?,
        placement(node),
    )
}

async fn connect(
    auth: &Authority,
    server: &str,
    expected: Option<&str>,
    agent: bool,
    hub: bool,
    research: bool,
) -> Result<(LinkClient, String)> {
    let placement = if research {
        ensure!(!agent, UNAVAILABLE);
        if hub {
            if expected.is_some() {
                Placement::SendHubResearch
            } else {
                Placement::DiscoverHubResearch
            }
        } else if expected.is_some() {
            Placement::SendResearch
        } else {
            Placement::DiscoverResearch
        }
    } else {
        match (agent, expected) {
            (false, _) => Placement::Measurement,
            (true, None) => Placement::DiscoverAgents,
            (true, Some(_)) => Placement::SendAgent,
        }
    };
    permits(auth, server, placement)?;
    let path = auth.host.home.join("identities/links");
    let id = server.to_owned();
    let managed = auth.principal.origin == Origin::ManagedLocal;
    let (registry, registration) = tokio::task::spawn_blocking(move || -> Result<_> {
        if managed {
            let (_, pin, _) = Registry::interact_destinations(&path)?
                .into_iter()
                .find(|(server, _, _)| *server == id)
                .ok_or(DeviceRevoked)?;
            return Ok((Registry::open(&path)?, pin));
        }
        let entry = Registry::summaries(&path)?
            .into_iter()
            .find(|entry| entry.server_id == id && entry.enabled)
            .ok_or(DeviceRevoked)?;
        Ok((Registry::open(&path)?, entry.registration_id))
    })
    .await??;
    ensure!(expected.is_none_or(|e| e == registration), DeviceRevoked);
    permits(auth, server, placement)?;
    let mut link = registry.connect_registration(&registration).await?;
    ensure!(
        link.host().id == server && link.host().scope == Scope::Interact,
        "{UNAVAILABLE}"
    );
    permits(auth, server, placement)?;
    let status = link.request(Operation::Status).await?;
    ensure!(
        status["status"] == "running"
            && status["serverId"] == server
            && (!hub || research || status["pairedHubMeasurements"] == 1)
            && status[if agent {
                "pairedSwarmAgents"
            } else if research {
                if hub {
                    "managedHubResearchReceive"
                } else {
                    "managedResearchReceive"
                }
            } else {
                "pairedSwarmMeasurements"
            }] == 1,
        "{UNAVAILABLE}"
    );
    permits(auth, server, placement)?;
    Ok((link, registration))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Offer {
    workspace_id: String,
    experiment_id: String,
    title: String,
    baseline_commit: String,
    binding: String,
}

fn link_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn hex(id: &str) -> bool {
    id.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn offers(value: Value) -> Result<Vec<Offer>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Catalog {
        items: Vec<Offer>,
    }
    let Catalog { items } = serde_json::from_value(value)?;
    let mut seen = BTreeSet::new();
    ensure!(items.len() <= 64, "{UNAVAILABLE}");
    for item in &items {
        ensure!(
            link_id(&item.workspace_id)
                && link_id(&item.experiment_id)
                && seen.insert((&item.workspace_id, &item.experiment_id))
                && !item.title.trim().is_empty()
                && item.title.len() <= 256
                && !item.title.chars().any(char::is_control)
                && item.binding.len() == 64
                && hex(&item.binding)
                && matches!(item.baseline_commit.len(), 40 | 64)
                && hex(&item.baseline_commit),
            "{UNAVAILABLE}"
        );
    }
    Ok(items)
}

async fn check_catalog(auth: &Authority, body: &Value) -> Result<()> {
    let guard = auth.clone();
    let body = body.clone();
    auth.host
        .db
        .call(move |db| {
            let workspace = field(&body, "workspaceId", 256)?;
            guard.authorize(db, workspace, &body)?;
            permits(
                &guard,
                field(&body, "serverId", 128)?,
                if body["type"] == "workspace.swarm.agents.request" {
                    Placement::DiscoverAgents
                } else if body["type"] == "workspace.swarm.research-offers.request" {
                    Placement::DiscoverResearch
                } else {
                    Placement::Measurement
                },
            )
        })
        .await
}

pub(super) async fn catalog(auth: &Authority, body: &Value) -> Result<Value> {
    let agent = body["type"] == "workspace.swarm.agents.request";
    let research = body["type"] == "workspace.swarm.research-offers.request";
    ensure!(
        (if agent {
            agent_owner(auth)
        } else if research {
            research_owner(auth)
        } else {
            is_owner(auth)
        }) && body.as_object().is_some_and(|o| o.len() == 4),
        "{UNAVAILABLE}"
    );
    let _slot = DISCOVERY
        .try_acquire()
        .context("Too many concurrent measurement catalogs")?;
    let server = field(body, "serverId", 128)?;
    ensure!(link_id(server), "{UNAVAILABLE}");
    check_catalog(auth, body).await?;
    let (mut link, registration) =
        timeout(CONNECT, connect(auth, server, None, agent, false, research))
            .await
            .ok()
            .and_then(Result::ok)
            .context(UNAVAILABLE)?;
    let catalog = json!({"action":"catalog"});
    let operation = if agent {
        Operation::paired_agent(catalog)?
    } else if research {
        Operation::managed_research(json!({"action":"catalog","sourceHostId":auth.host.server_id}))?
    } else {
        Operation::paired_measurement(catalog)?
    };
    let result = link
        .request(operation)
        .await
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let items = if agent {
        agents::offers(result)
    } else {
        offers(result).map(|offers| json!(offers))
    }
    .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    check_catalog(auth, body).await?;
    Ok(
        json!({"serverId":server,"registrationId":registration,"workspaceId":body["workspaceId"],"items":items}),
    )
}

fn claim(task: &SwarmDispatch, worker: &str, source: &str) -> Result<Value> {
    if let Some(pin) = &task.node.paired_agent {
        return Ok(
            json!({"workspaceId":pin.workspace_id,"swarmId":pin.swarm_id,
            "binding":pin.binding,"sourceHostId":source,"runId":task.attempt.run_id,
            "attemptId":task.attempt.id,"workerId":worker,"deadlineAt":task.deadline_at}),
        );
    }
    let pin = task.node.paired_measurement.as_ref().context(UNAVAILABLE)?;
    let mut claim = json!({"workspaceId":pin.workspace_id,"experimentId":task.node.experiment_id,
        "binding":pin.binding,"sourceHostId":source,"runId":task.attempt.run_id,
        "attemptId":task.attempt.id,"workerId":worker,"deadlineAt":task.deadline_at});
    if let Some(hub) = &task.node.hub_measurement {
        claim["hubMeasurement"] = json!(hub);
    }
    Ok(claim)
}

fn operation(claim: &Value, action: &str, research: bool) -> Result<Operation> {
    let mut request = claim.clone();
    request["action"] = json!(action);
    if request.get("swarmId").is_some() {
        Operation::paired_agent(request)
    } else if research {
        if request.get("hubMeasurement").is_some() {
            Operation::managed_hub_research(request)
        } else {
            Operation::managed_research(request)
        }
    } else {
        Operation::paired_measurement(request)
    }
}

fn failed(reason: &str) -> SwarmAttemptResult {
    SwarmAttemptResult {
        success: false,
        spent_cents: 0,
        summary: None,
        metrics: Default::default(),
        failure_reason: Some(reason.into()),
    }
}

enum Observation {
    Pending,
    Missing,
    Done(SwarmAttemptResult),
}

fn observe(claim: &Value, pinned: &mut Option<String>, value: &Value) -> Result<Observation> {
    let status = value["status"].as_str().context(UNAVAILABLE)?;
    ensure!(
        value
            .as_object()
            .is_some_and(|fields| fields.len() == 9 + usize::from(status == "kept"))
            && [
                "workspaceId",
                "experimentId",
                "sourceHostId",
                "runId",
                "attemptId",
                "workerId",
                "binding"
            ]
            .into_iter()
            .all(|key| value[key] == claim[key]),
        "{UNAVAILABLE}"
    );
    let id = value.get("experimentRunId").context(UNAVAILABLE)?;
    if id.is_null() {
        ensure!(
            pinned.is_none() && matches!(status, "missing" | "canceled" | "unconfirmed"),
            "{UNAVAILABLE}"
        );
        if status == "missing" {
            return Ok(Observation::Missing);
        }
        if status == "unconfirmed" {
            ensure!(claim.get("hubMeasurement").is_some(), UNAVAILABLE);
            return Ok(Observation::Pending);
        }
    } else {
        let id = id.as_str().context(UNAVAILABLE)?;
        let valid = if claim.get("hubMeasurement").is_some() {
            id.strip_prefix("exprun_schedule_")
                .is_some_and(|s| s.len() == 64 && hex(s))
        } else {
            id.strip_prefix("exprun_paired_")
                .is_some_and(|s| s.len() == 32 && hex(s))
        };
        ensure!(
            valid && pinned.as_deref().is_none_or(|prior| prior == id),
            "{UNAVAILABLE}"
        );
        *pinned = Some(id.into());
    }
    Ok(match status {
        "review" | "running" => Observation::Pending,
        "kept" => {
            let bytes = value["bytes"]
                .as_i64()
                .filter(|n| (0..=9_007_199_254_740_991).contains(n))
                .context(UNAVAILABLE)?;
            Observation::Done(SwarmAttemptResult {
                success: true,
                spent_cents: 0,
                summary: Some(format!(
                    "Paired measurement {}: {bytes} bytes (kept)",
                    id.as_str().context(UNAVAILABLE)?
                )),
                failure_reason: None,
                metrics: [("bytes".into(), bytes)].into(),
            })
        }
        "discarded" => Observation::Done(failed("The destination discarded this measurement.")),
        "canceled" => Observation::Done(failed("The destination canceled this measurement.")),
        "crashed" => Observation::Done(failed("The measurement failed on the selected host.")),
        _ => bail!(UNAVAILABLE),
    })
}

#[derive(Clone)]
struct Monitor {
    authority: Authority,
    task: SwarmDispatch,
    worker: String,
}

impl Monitor {
    fn current(&self, db: &Store, launch: bool) -> Result<bool> {
        let task = &self.task;
        let id = &task.attempt.id;
        let state = if launch {
            db.validate_swarm_dispatch(
                id,
                task.policy_revision,
                &self.worker,
                &Utc::now().to_rfc3339(),
            )?
        } else {
            db.read_swarm_dispatch_claim(id, task.policy_revision, &self.worker)?
        };
        if state.attempt.status != "running" {
            return Ok(false);
        }
        ensure!(state == *task, "paired workflow changed after dispatch");
        let auth = &self.authority;
        admit(auth, &task.node, &task.policy)?;
        let graph = db
            .swarm_run_definition(&task.attempt.run_id)?
            .context(UNAVAILABLE)?;
        ensure!(
            graph.owner_id == "local-owner" && graph.workspace_id == task.workspace_id,
            "{UNAVAILABLE}"
        );
        let scope = json!({"type":"workspace.swarm.node.request","swarmId":graph.id,"runId":task.attempt.run_id,
            "attemptId":id,"nodeId":task.node.id,"operation":{"action":"dispatch"},
            "targetHostId":task.node.host_id,"expectedPolicyRevision":task.policy_revision});
        auth.authorize(db, &task.workspace_id, &scope)?;
        Ok(true)
    }

    async fn active(&self, launch: bool) -> Result<bool> {
        let monitor = self.clone();
        self.authority
            .host
            .db
            .call(move |db| monitor.current(db, launch))
            .await
    }

    async fn remember(&self, remote: Option<&str>, stage: &'static str) -> Result<()> {
        let monitor = self.clone();
        let remote = remote.map(str::to_owned);
        self.authority
            .host
            .db
            .call(move |db| {
                let active = monitor.current(db, false)?;
                if active == (stage != "canceled") {
                    if monitor.task.node.paired_agent.is_some() {
                        use pilsner_storage::PairedAgentStage;
                        let stage = match stage {
                            "running" => PairedAgentStage::Running,
                            "review" => PairedAgentStage::Review,
                            "unconfirmed" => PairedAgentStage::Unconfirmed,
                            "canceled" => PairedAgentStage::Canceled,
                            _ => bail!("invalid paired workflow stage"),
                        };
                        return db.observe_paired_agent(
                            &monitor.task.attempt.id,
                            &monitor.worker,
                            remote.as_deref(),
                            stage,
                        );
                    }
                    db.observe_paired_measurement(
                        &monitor.task.attempt.id,
                        &monitor.worker,
                        remote.as_deref(),
                        stage,
                    )?;
                }
                Ok(())
            })
            .await
    }

    async fn settle(&self, mut result: SwarmAttemptResult, delivery: Delivery) -> Result<()> {
        let monitor = self.clone();
        self.authority
            .host
            .db
            .call(move |db| {
                let authorized = matches!(monitor.current(db, false), Ok(true));
                if result.success && !authorized {
                    result = failed(
                        "Source authority changed before the measurement could be confirmed.",
                    );
                }
                let task = &monitor.task;
                let current = db.read_swarm_dispatch_claim(
                    &task.attempt.id,
                    task.policy_revision,
                    &monitor.worker,
                )?;
                if current.attempt.status == "running" && task.node.paired_agent.is_some() {
                    use pilsner_storage::PairedAgentOutcome;
                    let remote = db.paired_agent_pin(&task.attempt.id, &monitor.worker)?;
                    let spent_cents = result.spent_cents;
                    let outcome = if delivery == Delivery::NotSent && remote.is_none() {
                        PairedAgentOutcome::NotSent
                    } else if delivery != Delivery::Acknowledged || !authorized || remote.is_none()
                    {
                        PairedAgentOutcome::Unconfirmed
                    } else if result.success {
                        PairedAgentOutcome::Completed { spent_cents }
                    } else {
                        PairedAgentOutcome::Failed { spent_cents }
                    };
                    db.settle_paired_agent(
                        &task.attempt.id,
                        task.policy_revision,
                        &monitor.worker,
                        remote.as_deref(),
                        outcome,
                        &Utc::now().to_rfc3339(),
                    )?;
                } else if current.attempt.status == "running"
                    && task.node.is_paired_hub_measurement()
                    && result.success
                {
                    let remote = db
                        .paired_measurement_pin(&task.attempt.id, &monitor.worker)?
                        .context(UNAVAILABLE)?;
                    ensure!(
                        delivery == Delivery::Acknowledged && authorized,
                        UNAVAILABLE
                    );
                    db.settle_paired_hub_measurement(
                        &task.attempt.id,
                        task.policy_revision,
                        &monitor.worker,
                        &remote,
                        u64::try_from(*result.metrics.get("bytes").context(UNAVAILABLE)?)?,
                        &Utc::now().to_rfc3339(),
                    )?;
                } else if current.attempt.status == "running" {
                    db.finish_swarm_attempt(
                        &task.attempt.id,
                        task.policy_revision,
                        &monitor.worker,
                        &result,
                        &Utc::now().to_rfc3339(),
                    )?;
                }
                db.unconfirmed_paired_stop(&task.attempt.id, &monitor.worker)?;
                Ok(())
            })
            .await
    }

    async fn run(&self, mut launch: bool, delivery: &mut Delivery) -> Result<SwarmAttemptResult> {
        let task = &self.task;
        let auth = &self.authority;
        let target = task.node.host_id.as_deref().context(UNAVAILABLE)?;
        let agent = task.node.paired_agent.is_some();
        let registration = task
            .node
            .paired_agent
            .as_ref()
            .map(|pin| &pin.registration_id)
            .or_else(|| {
                task.node
                    .paired_measurement
                    .as_ref()
                    .map(|pin| &pin.registration_id)
            })
            .context(UNAVAILABLE)?;
        let claim = claim(task, &self.worker, &auth.host.server_id)?;
        let research = matches!(
            placement(&task.node),
            Placement::SendResearch | Placement::SendHubResearch
        );
        let expected_hub: Option<String> = if task.node.is_paired_hub_measurement() {
            #[cfg(unix)]
            {
                Some(hub::reservation(self, launch).await?)
            }
            #[cfg(not(unix))]
            bail!(UNAVAILABLE);
        } else {
            None
        };
        let deadline = chrono::DateTime::parse_from_rfc3339(&task.deadline_at)?;
        let attempt = task.attempt.id.clone();
        let worker = self.worker.clone();
        let mut receipt = auth
            .host
            .db
            .call(move |db| {
                if agent {
                    db.paired_agent_pin(&attempt, &worker)
                } else {
                    db.paired_measurement_pin(&attempt, &worker)
                }
            })
            .await?;
        let mut reported = "";
        let mut next_is_cancel = false;
        let mut connection = None;
        let mut failures = 0u8;
        loop {
            if Utc::now() >= deadline {
                bail!("paired measurement budget expired");
            }
            if *auth.host.stop.borrow() {
                bail!("source stopped");
            }
            let stopping = !self.active(false).await?;
            let cancel = stopping || next_is_cancel;
            let _slot = LINKS.acquire().await?;
            if connection.is_none() {
                let opened = timeout(
                    CONNECT,
                    connect(
                        auth,
                        target,
                        Some(registration),
                        agent,
                        expected_hub.is_some(),
                        research,
                    ),
                )
                .await;
                match opened {
                    Ok(Ok((link, _))) => connection = Some(link),
                    Ok(Err(error)) if error.is::<DeviceRevoked>() => return Err(error),
                    _ if launch => {
                        return Ok(failed(
                            "The selected host or registration is unavailable. No measurement was sent.",
                        ));
                    }
                    _ => {
                        drop(_slot);
                        if !stopping && reported != "unconfirmed" {
                            self.remember(receipt.as_deref(), "unconfirmed").await?;
                            reported = "unconfirmed";
                        }
                        failures = failures.saturating_add(1);
                        tokio::time::sleep(backoff(failures)).await;
                        continue;
                    }
                }
            }
            let link = connection.as_mut().context(UNAVAILABLE)?;
            if launch && !cancel {
                ensure!(
                    if agent {
                        agent_owner(auth)
                    } else {
                        measurement_owner(auth, &task.node)
                    },
                    UNAVAILABLE
                );
                if agent {
                    permits(auth, target, Placement::SendAgent)?;
                    let catalog = link
                        .request(Operation::paired_agent(json!({"action":"catalog"}))?)
                        .await?;
                    agents::check_offer(&task.node, catalog)?;
                }
                if !self.active(true).await? {
                    bail!("attempt closed before launch");
                }
            }
            permits(auth, target, placement(&task.node))?;
            let action = if cancel {
                "cancel"
            } else if launch {
                "launch"
            } else {
                "status"
            };
            // The next request after *any* launch outcome is a status read.
            // Reissuing a timed-out write could start work after a grant changed.
            let request = operation(&claim, action, research)?;
            if action == "launch" {
                *delivery = Delivery::Uncertain;
            }
            launch = false;
            let response = link.request(request).await;
            drop(_slot);
            let reply = match response {
                Ok(value) => value,
                Err(error) if error.is::<DeviceRevoked>() || error.is::<OperationRefused>() => {
                    return Err(error);
                }
                Err(_) => {
                    connection = None;
                    if !stopping && reported != "unconfirmed" {
                        self.remember(receipt.as_deref(), "unconfirmed").await?;
                        reported = "unconfirmed";
                    }
                    failures = failures.saturating_add(1);
                    tokio::time::sleep(backoff(failures)).await;
                    continue;
                }
            };
            let outcome = if agent {
                agents::observe(&claim, &mut receipt, &reply, task.reserved_cents)?
            } else {
                if let Some(expected) = &expected_hub {
                    ensure!(
                        reply["experimentRunId"].is_null() || reply["experimentRunId"] == *expected,
                        UNAVAILABLE
                    );
                }
                observe(&claim, &mut receipt, &reply)?
            };
            failures = 0;
            if cancel {
                ensure!(
                    matches!(outcome, Observation::Done(_)),
                    "destination has not confirmed cancellation"
                );
                if stopping && reply["status"] == "canceled" {
                    self.remember(receipt.as_deref(), "canceled").await?;
                }
                return Ok(failed("No active measurement receipt was confirmed."));
            }
            let stage = match reply["status"].as_str() {
                Some("pending") if agent => Some("review"),
                Some("completed" | "failed" | "canceled") if agent && receipt.is_some() => {
                    Some("running")
                }
                Some("running") => Some("running"),
                Some("review") => Some("review"),
                Some("unconfirmed") if research && expected_hub.is_some() => Some("unconfirmed"),
                Some("kept") if reported.is_empty() || reported == "unconfirmed" => Some("running"),
                _ => None,
            };
            if let Some(stage) = stage
                && reported != stage
            {
                self.remember(receipt.as_deref(), stage).await?;
                reported = stage;
            }
            if !self.active(false).await? {
                continue;
            }
            match outcome {
                Observation::Done(result) => {
                    *delivery = Delivery::Acknowledged;
                    return Ok(result);
                }
                // A recovered observer has no new write authority. Only a live
                // writer fences a potentially late delivery of its own claim.
                Observation::Missing
                    if (if agent {
                        agent_owner(auth)
                    } else {
                        is_owner(auth)
                    }) =>
                {
                    next_is_cancel = true
                }
                Observation::Missing => {
                    return Ok(failed(
                        "No receipt was found after restart. Nothing was relaunched.",
                    ));
                }
                Observation::Pending => tokio::time::sleep(Duration::from_millis(850)).await,
            }
        }
    }
}

fn backoff(failures: u8) -> Duration {
    Duration::from_millis(250 * (1 << failures.min(5)))
}

#[derive(Clone, Copy, PartialEq)]
enum Delivery {
    NotSent,
    Uncertain,
    Acknowledged,
}

pub(super) async fn follow(
    authority: Authority,
    task: SwarmDispatch,
    worker: String,
    launch: bool,
) {
    let mut stopping = authority.host.stop.subscribe();
    let monitor = Monitor {
        authority,
        task,
        worker,
    };
    // A recovered observer cannot know whether a launch left the previous process.
    let mut delivery = if launch {
        Delivery::NotSent
    } else {
        Delivery::Uncertain
    };
    let outcome = tokio::select! {
        _=stopping.wait_for(|stopped|*stopped)=>return,
        result=monitor.run(launch, &mut delivery)=>result,
    };
    if *stopping.borrow() {
        return;
    }
    let result=outcome.unwrap_or_else(|_|failed(
        "The selected host did not confirm this measurement. Check its Research view and device grant before retrying."
    ));
    if monitor.settle(result, delivery).await.is_err() {
        tracing::warn!(
            "Could not record the paired measurement outcome; inspect the original claim"
        );
    }
}

pub(crate) fn recover_measurements(host: &Arc<Host>, pending: Vec<(SwarmDispatch, String)>) {
    for (task, worker) in pending {
        let origin = if matches!(
            placement(&task.node),
            Placement::SendResearch | Placement::SendHubResearch
        ) && host
            .policy
            .bind(Origin::Local)
            .is_ok_and(|origin| origin == Origin::ManagedLocal)
        {
            Origin::ManagedLocal
        } else {
            Origin::RecoveryLocal
        };
        let authority = Authority {
            host: host.clone(),
            principal: Principal {
                origin,
                session: None,
            },
            caps: RequestCapabilities {
                local_owner: true,
                ..Default::default()
            },
        };
        tokio::spawn(follow(authority, task, worker, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_must_match_every_claim_field_and_the_first_remote_run() -> Result<()> {
        let claim = json!({"workspaceId":"ws","experimentId":"exp","sourceHostId":"host",
            "runId":"run","attemptId":"attempt","workerId":"worker","binding":"a".repeat(64)});
        let mut reply = claim.clone();
        reply["status"] = json!("review");
        reply["experimentRunId"] = json!(format!("exprun_paired_{}", "b".repeat(32)));
        let mut pin = None;
        assert!(matches!(
            observe(&claim, &mut pin, &reply)?,
            Observation::Pending
        ));
        let original = pin.clone();
        for field in claim.as_object().unwrap().keys() {
            let mut other = reply.clone();
            other[field] = json!("stale");
            assert!(observe(&claim, &mut pin, &other).is_err(), "{field}");
        }
        for id in [
            Value::Null,
            json!("exprun_paired_"),
            json!(format!("exprun_paired_{}", "c".repeat(32))),
        ] {
            let mut other = reply.clone();
            other["experimentRunId"] = id;
            assert!(observe(&claim, &mut pin, &other).is_err());
        }
        reply["bytes"] = json!(12);
        assert!(observe(&claim, &mut pin, &reply).is_err());
        reply["status"] = json!("kept");
        for invalid in [
            json!(-1),
            json!(1.5),
            json!("12"),
            json!(9_007_199_254_740_992i64),
        ] {
            reply["bytes"] = invalid;
            assert!(observe(&claim, &mut pin, &reply).is_err());
        }
        assert_eq!(pin, original);
        reply["bytes"] = json!(12);
        assert!(
            matches!(observe(&claim, &mut pin, &reply)?, Observation::Done(r) if r.success && r.metrics["bytes"] == 12)
        );
        Ok(())
    }
}
