use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::RelayEndpoint;

pub(crate) const MAX_MESSAGE: usize = 96 * 1024;
const MAX_READ_REQUEST_BYTES: usize = 4096;
const MAX_READ_PAGE: u64 = 100;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const INVITE_PREFIX: &str = "pilsner-invite-v1.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Observe,
    Interact,
}

impl Scope {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::Interact => "interact",
        }
    }
    pub(crate) fn from_name(value: &str) -> Result<Self> {
        match value {
            "observe" => Ok(Self::Observe),
            "interact" => Ok(Self::Interact),
            _ => anyhow::bail!("unknown grant scope"),
        }
    }

    pub fn allows(self, operation: &Operation) -> bool {
        match operation {
            Operation::Status
            | Operation::Projects
            | Operation::Workspaces
            | Operation::Agents
            | Operation::Agent { .. }
            | Operation::Timeline { .. }
            | Operation::DirectoryRead { .. }
            | Operation::ToolRead { .. } => true,
            Operation::SendPrompt { .. }
            | Operation::QueuePrompt { .. }
            | Operation::Experiment { .. }
            | Operation::PairedMeasurement { .. }
            | Operation::ManagedResearch { .. }
            | Operation::ManagedHubResearch { .. }
            | Operation::PairedAgent { .. }
            | Operation::Memory { .. }
            | Operation::SwarmHandoffs { .. }
            | Operation::PackageInventory { .. }
            | Operation::Swarm { .. } => self == Self::Interact,
        }
    }
}

/// Exact set of actions available on the protected device channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Status,
    Projects,
    Workspaces,
    Agents,
    Agent {
        id: String,
    },
    Timeline {
        id: String,
        after: u64,
        limit: u16,
    },
    SendPrompt {
        id: String,
        prompt: String,
    },
    QueuePrompt {
        id: String,
        prompt: String,
        message_id: String,
    },
    DirectoryRead {
        request: Value,
    },
    Experiment {
        request: Value,
    },
    PairedMeasurement {
        request: Value,
    },
    ManagedResearch {
        request: Value,
    },
    ManagedHubResearch {
        request: Value,
    },
    PairedAgent {
        request: Value,
    },
    Memory {
        request: Value,
    },
    SwarmHandoffs {
        request: Value,
    },
    PackageInventory {
        request: Value,
    },
    Swarm {
        request: Value,
    },
    #[serde(deserialize_with = "deserialize_tool_read")]
    ToolRead {
        method: String,
        args: Value,
    },
}

impl Operation {
    /// Construct a request for a bounded, one-shot public directory read.
    pub fn directory_read(request: Value) -> Result<Self> {
        directory_request(&request)?;
        Ok(Self::DirectoryRead { request })
    }

    pub fn experiment(request: Value) -> Result<Self> {
        experiment_request(&request)?;
        Ok(Self::Experiment { request })
    }

    pub fn paired_measurement(request: Value) -> Result<Self> {
        measurement_request(&request)?;
        Ok(Self::PairedMeasurement { request })
    }

    pub fn managed_research(request: Value) -> Result<Self> {
        managed_research_request(&request)?;
        Ok(Self::ManagedResearch { request })
    }

    pub fn managed_hub_research(request: Value) -> Result<Self> {
        managed_hub_request(&request)?;
        Ok(Self::ManagedHubResearch { request })
    }

    pub fn paired_agent(request: Value) -> Result<Self> {
        paired_claim(&request, "swarmId")?;
        Ok(Self::PairedAgent { request })
    }

    pub fn memory(request: Value) -> Result<Self> {
        memory_request(&request)?;
        Ok(Self::Memory { request })
    }

    pub fn swarm_handoffs(request: Value) -> Result<Self> {
        swarm_handoffs_request(&request)?;
        Ok(Self::SwarmHandoffs { request })
    }

    pub fn package_inventory(request: Value) -> Result<Self> {
        package_inventory_request(&request)?;
        Ok(Self::PackageInventory { request })
    }

    pub fn swarm(request: Value) -> Result<Self> {
        swarm_request(&request)?;
        Ok(Self::Swarm { request })
    }

    /// Construct one of the bounded public MCP reads for a paired host.
    pub fn tool_read(method: &str, args: Value) -> Result<Self> {
        validate_tool_read(method, &args)?;
        Ok(Self::ToolRead {
            method: method.to_owned(),
            args,
        })
    }

    pub fn queue_prompt(id: String, prompt: String, message_id: String) -> Result<Self> {
        let op = Self::QueuePrompt {
            id,
            prompt,
            message_id,
        };
        op.validate()?;
        Ok(op)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match self {
            Self::Agent { id }
            | Self::Timeline { id, .. }
            | Self::SendPrompt { id, .. }
            | Self::QueuePrompt { id, .. } => valid_id(id)?,
            _ => (),
        }
        match self {
            Self::Timeline { limit, after, .. } => ensure!(
                (1..=100).contains(limit) && *after <= i64::MAX as u64,
                "invalid timeline bounds"
            ),
            Self::DirectoryRead { request } => directory_request(request)?,
            Self::Experiment { request } => experiment_request(request)?,
            Self::PairedMeasurement { request } => measurement_request(request)?,
            Self::ManagedResearch { request } => managed_research_request(request)?,
            Self::ManagedHubResearch { request } => managed_hub_request(request)?,
            Self::PairedAgent { request } => paired_claim(request, "swarmId")?,
            Self::Swarm { request } => swarm_request(request)?,
            Self::Memory { request } => memory_request(request)?,
            Self::SwarmHandoffs { request } => swarm_handoffs_request(request)?,
            Self::PackageInventory { request } => package_inventory_request(request)?,
            Self::ToolRead { method, args } => validate_tool_read(method, args)?,
            Self::QueuePrompt {
                prompt, message_id, ..
            } => {
                valid_id(message_id)?;
                validate_prompt(prompt)?;
            }
            Self::SendPrompt { prompt, .. } => validate_prompt(prompt)?,
            _ => (),
        }
        Ok(())
    }

    /// Fixed Pilsner control API method and parameters for use by daemon adapters.
    pub fn rpc(&self) -> (&'static str, Value) {
        match self {
            Self::Status => ("status", json!({})),
            Self::Projects => ("project.list", json!({})),
            Self::Workspaces => ("workspace.list", json!({"archived":false})),
            Self::Agents => ("agent.list", json!({"archived":false})),
            Self::Agent { id } => ("agent.get", json!({"id":id})),
            Self::Timeline { id, after, limit } => {
                ("agent.logs", json!({"id":id,"after":after,"limit":limit}))
            }
            Self::SendPrompt { id, prompt } => ("agent.send", json!({"id":id,"prompt":prompt})),
            Self::DirectoryRead { .. } => ("directory.read", json!({})),
            Self::Experiment { .. } => ("experiment.request", json!({})),
            Self::PairedMeasurement { .. } => ("swarm.measurement", json!({})),
            Self::ManagedResearch { .. } => ("research.placement.receive", json!({})),
            Self::ManagedHubResearch { .. } => ("research.hub-placement.receive", json!({})),
            Self::PairedAgent { .. } => ("swarm.paired_agent", json!({})),
            Self::Swarm { .. } => ("swarm.request", json!({})),
            Self::Memory { .. } => ("memory.request", json!({})),
            Self::SwarmHandoffs { .. } => ("swarm_handoffs.request", json!({})),
            Self::PackageInventory { .. } => ("package_inventory.request", json!({})),
            Self::ToolRead { .. } => ("mcp.host.read", json!({})),
            Self::QueuePrompt { .. } => ("paired.queue", json!({})),
        }
    }
}

fn managed_research_request(request: &Value) -> Result<()> {
    if request["action"] == "catalog" {
        ensure!(
            request.as_object().is_some_and(|o| o.len() == 2),
            "invalid Research catalog request"
        );
        return valid_id(request["sourceHostId"].as_str().unwrap_or_default());
    }
    paired_claim(request, "experimentId")
}

fn managed_hub_request(request: &Value) -> Result<()> {
    ensure!(request.get("hubMeasurement").is_some(), "Hub pin required");
    let mut claim = request.clone();
    if request["action"] == "hubReview" {
        valid_id(request["sourceHostId"].as_str().unwrap_or_default())?;
        claim
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("invalid Hub review"))?
            .remove("sourceHostId");
    }
    measurement_request(&claim)
}

fn measurement_request(request: &Value) -> Result<()> {
    if let Some(pin) = request.get("hubMeasurement") {
        ensure!(
            pin.as_object().is_some_and(|o| o.len() == 8)
                && pin["workspaceId"] == request["workspaceId"]
                && pin["expiresMs"].as_i64().is_some_and(|v| v > 0)
                && pin["revision"].as_i64().is_some_and(|v| v > 0),
            "invalid Hub measurement"
        );
        for name in ["runId", "workerId"] {
            let id = pin[name].as_str().and_then(|s| Uuid::parse_str(s).ok());
            ensure!(id.is_some_and(|u| !u.is_nil()), "invalid Hub identity");
        }
        for name in ["hubOrigin", "trigger", "scheduleId"] {
            bounded_text(&pin[name], 256, false)?;
        }
        for name in ["workspaceId", "experimentId"] {
            valid_id(request[name].as_str().unwrap_or_default())?;
        }
        if request["action"] == "hubReview" {
            ensure!(
                request.as_object().is_some_and(|o| o.len() == 4),
                "invalid Hub review"
            );
            return Ok(());
        }
        let mut claim = request.clone();
        claim.as_object_mut().unwrap().remove("hubMeasurement");
        return paired_claim(&claim, "experimentId");
    }
    paired_claim(request, "experimentId")
}

fn paired_claim(request: &Value, target: &str) -> Result<()> {
    if request == &json!({"action":"catalog"}) {
        return Ok(());
    }
    ensure!(
        matches!(
            request["action"].as_str(),
            Some("launch" | "status" | "cancel")
        ) && request.as_object().is_some_and(|items| items.len() == 9)
            && request["binding"]
                .as_str()
                .is_some_and(|binding| binding.len() == 64
                    && binding
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
            && request["deadlineAt"]
                .as_str()
                .is_some_and(|date| (20..=64).contains(&date.len())
                    && date.is_ascii()
                    && !date.bytes().any(|c| c.is_ascii_control())),
        "invalid paired workflow claim"
    );
    for name in [
        "workspaceId",
        target,
        "sourceHostId",
        "runId",
        "attemptId",
        "workerId",
    ] {
        valid_id(request[name].as_str().unwrap_or_default())?;
    }
    Ok(())
}

#[test]
fn paired_measurements_require_interact_and_an_exact_claim() {
    let mut request = json!({"action":"launch","workspaceId":"w","experimentId":"e",
        "binding":"a".repeat(64),"sourceHostId":"src","runId":"r","attemptId":"a",
        "workerId":"worker","deadlineAt":"2026-12-30T10:30:00Z"});
    for action in ["launch", "status", "cancel"] {
        request["action"] = json!(action);
        let op = Operation::paired_measurement(request.clone()).unwrap();
        assert!(Scope::Interact.allows(&op));
        assert!(!Scope::Observe.allows(&op));
    }
    let read = Operation::paired_measurement(json!({"action":"catalog"})).unwrap();
    assert!(!Scope::Observe.allows(&read));
    for (name, value) in [
        ("action", json!("keep")),
        ("workerId", json!("")),
        ("binding", json!("a")),
        ("bytes", json!(7)),
        ("action", json!("catalog")),
        ("session", json!("fake")),
    ] {
        let mut bad = request.clone();
        bad[name] = value;
        assert!(Operation::paired_measurement(bad).is_err());
    }
}

#[test]
fn paired_hub_review_never_grants_a_write_or_accepts_payload_fields() {
    let pin = json!({"runId":Uuid::new_v4(),"workerId":Uuid::new_v4(),"hubOrigin":"https://hub.example",
        "workspaceId":"destination","trigger":"measure","revision":1, "expiresMs":42,"scheduleId":"sch_fixture"});
    let review = json!({"action":"hubReview","experimentId":"exp","workspaceId":"destination","hubMeasurement":pin});
    let op = Operation::paired_measurement(review.clone()).unwrap();
    assert!(!Scope::Observe.allows(&op));
    assert!(Scope::Interact.allows(&op));
    for (name, value) in [
        ("action", json!("launch")),
        ("action", json!("keep")),
        ("workspaceId", json!("another")),
        ("prompt", json!("extra")),
    ] {
        let mut changed = review.clone();
        changed[name] = value;
        assert!(Operation::paired_measurement(changed).is_err());
    }
    let mut claim = json!({"action":"launch","workspaceId":"destination","experimentId":"exp",
        "binding":"a".repeat(64),"sourceHostId":"src","runId":"r","attemptId":"a",
        "workerId":"worker","deadlineAt":"2026-12-30T10:30:00Z","hubMeasurement":pin});
    for action in ["launch", "status", "cancel"] {
        claim["action"] = json!(action);
        assert!(Operation::paired_measurement(claim.clone()).is_ok());
    }
    claim["hubMeasurement"]["token"] = json!("unsupported");
    assert!(Operation::paired_measurement(claim).is_err());
}

#[test]
fn paired_agents_do_not_accept_prompts_or_destination_overrides() {
    let mut request = json!({"action":"launch","workspaceId":"w","swarmId":"s",
        "binding":"a".repeat(64),"sourceHostId":"src","runId":"r","attemptId":"a",
        "workerId":"worker","deadlineAt":"2026-12-30T10:30:00Z"});
    for action in ["launch", "status", "cancel"] {
        request["action"] = json!(action);
        let op = Operation::paired_agent(request.clone()).unwrap();
        assert!(Scope::Interact.allows(&op));
        assert!(!Scope::Observe.allows(&op));
        op.validate().unwrap();
    }
    let catalog = Operation::paired_agent(json!({"action":"catalog"})).unwrap();
    assert!(!Scope::Observe.allows(&catalog));
    for key in [
        "prompt",
        "agentId",
        "provider",
        "evaluator",
        "command",
        "reservedCents",
    ] {
        let mut bad = request.clone();
        bad[key] = json!("caller value");
        assert!(Operation::paired_agent(bad).is_err(), "{key}");
    }
    let mut bad = request.clone();
    bad.as_object_mut().unwrap().remove("swarmId");
    bad["experimentId"] = json!("experiment");
    assert!(Operation::paired_agent(bad).is_err());
}

fn swarm_handoffs_request(request: &Value) -> Result<()> {
    ensure!(
        request["type"] == "workspace.swarm.handoffs.request"
            && request.as_object().is_some_and(|object| object.len() == 6),
        "invalid paired swarm handoff request"
    );
    for key in ["requestId", "workspaceId", "swarmId", "runId"] {
        valid_id(
            request[key]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("invalid paired handoff ID"))?,
        )?;
    }
    ensure!(
        request["expectedRunRevision"]
            .as_u64()
            .is_some_and(|n| (1..=MAX_SAFE_INTEGER).contains(&n)),
        "invalid paired swarm run revision"
    );
    Ok(())
}

#[test]
fn paired_swarm_handoffs_is_an_exact_read_only_scope() {
    let request = json!({"type":"workspace.swarm.handoffs.request","requestId":"r","workspaceId":"ws",
        "swarmId":"swarm","runId":"run","expectedRunRevision":2});
    let op = Operation::swarm_handoffs(request.clone()).unwrap();
    assert!(Scope::Interact.allows(&op));
    assert!(!Scope::Observe.allows(&op));
    for (name, value) in [
        ("operation", json!({"action":"handoff"})),
        ("runId", json!(null)),
        ("expectedRunRevision", json!(0)),
        ("type", json!("workspace.agent_graph.messages.list.request")),
    ] {
        let mut bad = request.clone();
        bad[name] = value;
        assert!(Operation::swarm_handoffs(bad).is_err(), "{name}");
    }
}

fn package_inventory_request(request: &Value) -> Result<()> {
    ensure!(
        request["type"] == "workspace.packages.inventory.request"
            && request.as_object().is_some_and(|fields| fields.len() == 3),
        "invalid paired package inventory request"
    );
    for key in ["requestId", "workspaceId"] {
        valid_id(
            request[key]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("invalid paired package ID"))?,
        )?;
    }
    Ok(())
}

#[test]
fn paired_package_inventory_accepts_only_a_workspace_read() {
    let mut body =
        json!({"type":"workspace.packages.inventory.request","requestId":"r","workspaceId":"ws"});
    let op = Operation::package_inventory(body.clone()).unwrap();
    assert!(!Scope::Observe.allows(&op));
    assert!(Scope::Interact.allows(&op));
    body["enabledOnly"] = json!(true);
    assert!(Operation::package_inventory(body).is_err());
    assert!(Operation::package_inventory(json!({"type":"capability_packages.lock.get.request","requestId":"r","workspaceId":"ws"})).is_err());
}

fn memory_request(request: &Value) -> Result<()> {
    let (search, export) = match request["type"].as_str() {
        Some("workspace.memory.shared.access.request") => (false, false),
        Some("workspace.memory.shared.search.request") => (true, false),
        Some("workspace.memory.shared.export.request") => (false, true),
        _ => anyhow::bail!("unsupported paired memory action"),
    };
    let object = request
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("invalid paired memory request"))?;
    ensure!(
        object.keys().all(
            |key| matches!(key.as_str(), "type" | "requestId" | "workspaceId")
                || search && matches!(key.as_str(), "query" | "limit")
                || export && key == "exportGrant"
        ),
        "invalid paired memory fields"
    );
    for key in ["requestId", "workspaceId"] {
        valid_id(
            request[key]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("invalid paired memory ID"))?,
        )?;
    }
    if export {
        let grant = &request["exportGrant"];
        ensure!(
            grant.as_object().is_some_and(|g| g.len() == 2)
                && grant["revision"]
                    .as_u64()
                    .is_some_and(|r| (1..=MAX_SAFE_INTEGER).contains(&r)),
            "invalid paired export grant"
        );
        valid_id(grant["membershipId"].as_str().unwrap_or_default())?;
    }
    if search {
        ensure!(
            request["query"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty()
                    && text.len() <= 256
                    && !text.contains('\0')),
            "invalid paired memory query"
        );
        ensure!(
            object
                .get("limit")
                .is_none_or(|limit| limit.as_u64().is_some_and(|n| (1..=20).contains(&n))),
            "invalid paired memory limit"
        );
    }
    Ok(())
}

#[test]
fn paired_memory_is_interact_only_and_read_only() {
    let access = json!({"type":"workspace.memory.shared.access.request","requestId":"r","workspaceId":"workspace"});
    let op = Operation::memory(access.clone()).unwrap();
    assert!(Scope::Interact.allows(&op));
    assert!(!Scope::Observe.allows(&op));
    let mut search = access.clone();
    search["type"] = json!("workspace.memory.shared.search.request");
    search["query"] = json!("a literal query");
    assert!(Operation::memory(search.clone()).is_ok());
    let mut export = access.clone();
    export["type"] = json!("workspace.memory.shared.export.request");
    assert!(Operation::memory(export.clone()).is_err());
    export["exportGrant"] = json!({"membershipId":"member_1","revision":1});
    let read = Operation::memory(export.clone()).unwrap();
    assert!(Scope::Interact.allows(&read));
    assert!(!Scope::Observe.allows(&read));
    for grant in [
        json!({"membershipId":"","revision":1}),
        json!({"membershipId":"member_1","revision":0}),
        json!({"membershipId":"member_1","revision":1,"scope":"local"}),
    ] {
        let mut malformed = export.clone();
        malformed["exportGrant"] = grant;
        assert!(Operation::memory(malformed).is_err());
    }
    export["scope"] = json!("local");
    assert!(Operation::memory(export).is_err());
    for (key, value) in [
        ("type", json!("workspace.memory.export.request")),
        ("scope", json!("local")),
        ("query", json!("")),
        ("query", json!("a".repeat(257))),
        ("limit", json!(21)),
    ] {
        let mut invalid = search.clone();
        invalid[key] = value;
        assert!(Operation::memory(invalid).is_err(), "{key}");
    }
}

fn swarm_request(request: &Value) -> Result<()> {
    let dispatch = request["type"] == "workspace.swarm.node.request";
    let start = request["type"] == "workspace.swarm.control.request" && request["action"] == "run";
    if dispatch || request["type"] == "workspace.swarm.control.request" {
        for key in ["expectedRunRevision", "expectedPolicyRevision"] {
            if start && key == "expectedRunRevision" {
                continue;
            }
            ensure!(
                request[key]
                    .as_u64()
                    .is_some_and(|v| (1..=MAX_SAFE_INTEGER).contains(&v)),
                "invalid paired swarm revision"
            );
        }
    }
    let required: &[&str] = match request["type"].as_str() {
        Some("workspace.swarm.list.request") => &["workspaceId"],
        Some("workspace.swarm.inspect.request") => &["swarmId"],
        Some("workspace.swarm.draft.request") => {
            ensure!(
                request["version"] == 1
                    && request["expectedPolicyRevision"]
                        .as_u64()
                        .is_some_and(|v| (1..=MAX_SAFE_INTEGER).contains(&v))
                    && request["expectedDefinitionDigest"]
                        .as_str()
                        .is_some_and(|s| s.len() == 64
                            && s.bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
                    && request["title"].as_str().is_some_and(|s| !s.is_empty()
                        && s.len() <= 120
                        && s.trim() == s
                        && !s.chars().any(char::is_control)),
                "invalid paired swarm draft review"
            );
            &[
                "version",
                "workspaceId",
                "sourceSwarmId",
                "targetHostId",
                "expectedDefinitionDigest",
                "expectedPolicyRevision",
                "title",
                "idempotencyKey",
            ]
        }
        Some("workspace.swarm.control.request") if start => {
            ensure!(
                request["expectedDefinitionDigest"]
                    .as_str()
                    .is_some_and(|digest| {
                        digest.len() == 64
                            && digest
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    }),
                "invalid paired swarm definition digest"
            );
            &[
                "swarmId",
                "action",
                "targetHostId",
                "expectedDefinitionDigest",
                "expectedPolicyRevision",
                "idempotencyKey",
            ]
        }
        Some("workspace.swarm.control.request") => {
            ensure!(
                matches!(
                    request["action"].as_str(),
                    Some("pause" | "resume" | "cancel" | "emergencyStop" | "retry")
                ),
                "unsupported paired swarm control"
            );
            ensure!(
                request.get("nodeId").is_some() == (request["action"] == "retry"),
                "only a paired retry requires a node"
            );
            &[
                "swarmId",
                "action",
                "runId",
                "expectedRunRevision",
                "expectedPolicyRevision",
                "idempotencyKey",
            ]
        }
        Some("workspace.swarm.node.request") => {
            ensure!(
                request["operation"] == json!({"action":"dispatch"}),
                "unsupported paired swarm node operation"
            );
            &[
                "swarmId",
                "runId",
                "nodeId",
                "attemptId",
                "operation",
                "expectedRunRevision",
                "expectedPolicyRevision",
                "idempotencyKey",
            ]
        }
        _ => anyhow::bail!("unsupported paired swarm request"),
    };
    let fields = request
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("invalid paired swarm request"))?;
    ensure!(
        required.iter().all(|key| fields.contains_key(*key))
            && fields
                .keys()
                .all(|key| matches!(key.as_str(), "type" | "requestId")
                    || required.contains(&key.as_str())
                    || (key == "runId" && request["type"] == "workspace.swarm.inspect.request")
                    || (key == "nodeId" && request["action"] == "retry")),
        "invalid paired swarm fields"
    );
    for key in [
        "requestId",
        "workspaceId",
        "swarmId",
        "sourceSwarmId",
        "nodeId",
        "attemptId",
        "targetHostId",
        "runId",
        "idempotencyKey",
    ] {
        if key == "requestId" || fields.contains_key(key) {
            valid_id(
                request[key]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("invalid paired swarm ID"))?,
            )?;
        }
    }
    Ok(())
}

#[test]
fn paired_swarm_draft_accepts_only_an_exact_named_review() {
    let draft = json!({"type":"workspace.swarm.draft.request","version":1,"requestId":"request",
        "workspaceId":"workspace","sourceSwarmId":"source","targetHostId":"host",
        "expectedPolicyRevision":7,"expectedDefinitionDigest":"a".repeat(64),
        "title":"Review source bytes","idempotencyKey":"key"});
    assert!(Operation::swarm(draft.clone()).is_ok());
    for (field, value) in [
        ("version", json!(2)),
        ("title", json!("four\nbytes")),
        ("title", json!(" ")),
        ("expectedPolicyRevision", json!(0)),
        ("expectedDefinitionDigest", json!("a".repeat(63))),
        ("targetHostId", json!("../other")),
        ("nodes", json!([])),
        ("action", json!("run")),
        ("definition", json!({})),
    ] {
        let mut changed = draft.clone();
        changed[field] = value;
        assert!(Operation::swarm(changed).is_err(), "{field}");
    }
}

#[test]
fn paired_swarm_start_requires_the_destination_and_exact_definition() {
    let request = json!({"type":"workspace.swarm.control.request","requestId":"r1",
        "swarmId":"graph","action":"run","targetHostId":"srv_target",
        "expectedDefinitionDigest":"a".repeat(64),"expectedPolicyRevision":1,"idempotencyKey":"once"});
    let op = Operation::swarm(request.clone()).unwrap();
    assert!(Scope::Interact.allows(&op));
    assert!(!Scope::Observe.allows(&op));
    for (key, value) in [
        ("runId", json!("already")),
        ("nodeId", json!("node")),
        ("expectedRunRevision", json!(1)),
        ("targetHostId", json!("")),
        ("expectedDefinitionDigest", json!("A".repeat(64))),
        ("expectedPolicyRevision", json!(0)),
        ("definition", json!({"nodes":[]})),
    ] {
        let mut invalid = request.clone();
        invalid[key] = value;
        assert!(Operation::swarm(invalid).is_err(), "{key}");
    }
}

#[test]
fn paired_swarm_dispatch_accepts_only_an_exact_attempt() {
    let request = json!({
        "type":"workspace.swarm.node.request","requestId":"r1","swarmId":"graph",
        "runId":"run","nodeId":"measure","attemptId":"attempt","operation":{"action":"dispatch"},
        "expectedRunRevision":1,"expectedPolicyRevision":2,"idempotencyKey":"once",
    });
    let operation = Operation::swarm(request.clone()).unwrap();
    assert!(!Scope::Observe.allows(&operation));
    assert!(Scope::Interact.allows(&operation));
    for (field, value) in [
        ("attemptId", json!("")),
        ("operation", json!({"action":"dispatch","prompt":"extra"})),
        ("operation", json!({"action":"reassign","agentId":"other"})),
        ("operation", json!({"action":"handoff","summary":"extra"})),
        ("targetHostId", json!("other")),
        ("expectedPolicyRevision", json!(0)),
    ] {
        let mut invalid = request.clone();
        invalid[field] = value;
        assert!(Operation::swarm(invalid).is_err());
    }
}

#[test]
fn swarm_controls_are_scoped_to_interactive_existing_runs() {
    let request = json!({"type":"workspace.swarm.control.request", "requestId":"r1",
        "swarmId":"graph", "runId":"run", "action":"pause", "expectedRunRevision":1,
        "expectedPolicyRevision":2, "idempotencyKey":"once"});
    let operation = Operation::swarm(request.clone()).unwrap();
    assert!(!Scope::Observe.allows(&operation));
    assert!(Scope::Interact.allows(&operation));
    let mut retry = request.clone();
    retry["action"] = json!("retry");
    retry["nodeId"] = json!("analyze");
    let op = Operation::swarm(retry.clone()).unwrap();
    assert!(!Scope::Observe.allows(&op));
    assert!(Scope::Interact.allows(&op));
    for (field, value) in [
        ("nodeId", json!("")),
        ("action", json!("pause")),
        ("prompt", json!("additional instructions")),
        ("expectedRunRevision", json!(0)),
    ] {
        let mut invalid = retry.clone();
        invalid[field] = value;
        assert!(Operation::swarm(invalid).is_err());
    }
    for (field, value) in [
        ("action", json!("run")),
        ("action", json!("retry")),
        ("expectedRunRevision", json!(0)),
        ("expectedPolicyRevision", json!(null)),
        ("agentId", json!("unrelated")),
        ("idempotencyKey", json!("")),
        ("type", json!("workspace.swarm.approval.decide.request")),
    ] {
        let mut invalid = request.clone();
        invalid[field] = value;
        assert!(Operation::Swarm { request: invalid }.validate().is_err());
    }
}

fn experiment_request(request: &Value) -> Result<()> {
    let (required, optional): (&[&str], &[&str]) = match request["type"].as_str() {
        Some("workspace.experiment.list.request") => (&["workspaceId"], &[]),
        Some("workspace.experiment.create.request") => (&["definition"], &[]),
        Some("workspace.experiment.inspect.request") => (&["experimentId"], &["runId"]),
        Some("workspace.experiment.control.request") => (
            &["experimentId", "action", "targetHostId"],
            &["runId", "expectedRevision"],
        ),
        Some("workspace.experiment.decision.request") => (
            &["runId", "decision", "reason", "idempotencyKey"],
            &["sweepDigest"],
        ),
        _ => anyhow::bail!("unsupported paired experiment request"),
    };
    let fields = request
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("invalid paired experiment request"))?;
    ensure!(
        fields.get("sweepDigest").is_none_or(|digest| digest
            .as_str()
            .is_some_and(|text| text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()))),
        "invalid sweep digest"
    );
    ensure!(
        required.iter().all(|key| fields.contains_key(*key))
            && fields
                .keys()
                .all(|key| matches!(key.as_str(), "type" | "requestId")
                    || required.contains(&key.as_str())
                    || optional.contains(&key.as_str())),
        "invalid paired experiment fields"
    );
    ensure!(
        serde_json::to_vec(request)?.len() <= 32 * 1024,
        "paired experiment request too large"
    );
    for key in [
        "requestId",
        "workspaceId",
        "experimentId",
        "targetHostId",
        "runId",
        "idempotencyKey",
    ] {
        if key == "requestId" || fields.contains_key(key) {
            valid_id(
                fields
                    .get(key)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("invalid paired experiment ID"))?,
            )?;
        }
    }
    Ok(())
}

fn deserialize_tool_read<'de, D>(deserializer: D) -> std::result::Result<(String, Value), D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ToolReadFields {
        method: String,
        args: Value,
    }
    let ToolReadFields { method, args } = ToolReadFields::deserialize(deserializer)?;
    validate_tool_read(&method, &args).map_err(serde::de::Error::custom)?;
    Ok((method, args))
}

fn validate_tool_read(method: &str, args: &Value) -> Result<()> {
    const STATUSES: &[&str] = &["initializing", "idle", "running", "error", "closed"];
    let (allowed, required): (&[&str], _) = match method {
        "workspace.discover" => (
            &["query", "projectId", "cwd", "includeBackground", "limit"],
            None,
        ),
        "agent.discover" => (
            &[
                "query",
                "workspaceId",
                "cwd",
                "statuses",
                "includeArchived",
                "includeBackground",
                "limit",
            ],
            None,
        ),
        "workspace.inspect" => (&["workspaceId"], Some("workspaceId")),
        "agent.status" => (&["agentId"], Some("agentId")),
        "agent.activity" => (&["agentId", "limit"], Some("agentId")),
        _ => anyhow::bail!("unsupported paired tool read"),
    };
    let object = args
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("paired tool arguments must be an object"))?;
    if method == "agent.activity" {
        page_limit(&args["limit"])?;
    }
    // Singular reads must carry an explicit ID; the destination must look it up exactly.
    ensure!(
        required.is_none_or(|key| object.contains_key(key)),
        "missing paired tool resource ID"
    );
    for (key, value) in object {
        let key = key.as_str();
        ensure!(allowed.contains(&key), "unsupported paired tool argument");
        match key {
            "agentId" | "workspaceId" | "projectId" => bounded_id(value)?,
            "query" | "cwd" => {
                let max = if key == "query" { 1024 } else { 4096 };
                ensure!(
                    value.as_str().is_some_and(|text| {
                        text.len() <= max
                            && text.trim() == text
                            && !text.contains('\0')
                            && (key == "query" || !text.is_empty())
                    }),
                    "invalid paired tool text argument"
                );
            }
            "limit" => page_limit(value)?,
            "includeArchived" | "includeBackground" => {
                ensure!(value.as_bool() == Some(false), "invalid paired tool scope");
            }
            "statuses" => ensure!(
                value.as_array().is_some_and(|statuses| {
                    statuses.len() <= STATUSES.len()
                        && statuses
                            .iter()
                            .all(|status| status.as_str().is_some_and(|s| STATUSES.contains(&s)))
                }),
                "invalid paired tool statuses"
            ),
            _ => anyhow::bail!("unsupported paired tool argument"),
        }
    }
    ensure!(
        serde_json::to_vec(&(method, args))?.len() <= MAX_READ_REQUEST_BYTES,
        "paired tool read request is too large"
    );
    Ok(())
}

fn validate_prompt(prompt: &str) -> Result<()> {
    ensure!(
        !prompt.trim().is_empty() && prompt.len() <= 12 * 1024 && !prompt.contains('\0'),
        "invalid prompt"
    );
    Ok(())
}

fn fields(value: &Value, allowed: &[&str]) -> Result<()> {
    ensure!(
        value
            .as_object()
            .is_some_and(|object| object.keys().all(|key| allowed.contains(&key.as_str()))),
        "invalid directory read fields"
    );
    Ok(())
}

fn bounded_text(value: &Value, maximum: usize, empty: bool) -> Result<()> {
    ensure!(
        value
            .as_str()
            .is_some_and(|text| (empty || !text.is_empty())
                && text.len() <= maximum
                && !text.chars().any(char::is_control)),
        "invalid directory read string"
    );
    Ok(())
}

fn bounded_id(value: &Value) -> Result<()> {
    valid_id(value.as_str().unwrap_or_default())
}

fn page_limit(value: &Value) -> Result<()> {
    ensure!(
        value
            .as_u64()
            .is_some_and(|limit| (1..=MAX_READ_PAGE).contains(&limit)),
        "invalid directory page limit"
    );
    Ok(())
}

fn directory_request(request: &Value) -> Result<()> {
    let kind = request["type"].as_str().unwrap_or_default();
    bounded_text(&request["requestId"], 128, false)?;
    match kind {
        "fetch_agent_request" | "fetch_workspace_request" => {
            let identifier = if kind == "fetch_agent_request" {
                "agentId"
            } else {
                "workspaceId"
            };
            fields(request, &["type", "requestId", identifier])?;
            bounded_id(&request[identifier])?;
        }
        "fetch_agents_request" | "fetch_workspaces_request" => {
            fields(
                request,
                &[
                    "type",
                    "requestId",
                    "filter",
                    "page",
                    "sort",
                    "order",
                    "scope",
                    "includeBackground",
                ],
            )?;
            let agents = kind == "fetch_agents_request";
            if let Some(scope) = request.get("scope") {
                ensure!(agents && scope == "active", "invalid directory scope");
            }
            if let Some(order) = request.get("order") {
                ensure!(
                    agents && matches!(order.as_str(), Some("updated_at" | "attention")),
                    "invalid directory order"
                );
            }
            if let Some(background) = request.get("includeBackground") {
                ensure!(
                    background.is_boolean(),
                    "invalid directory background filter"
                );
            }
            if let Some(filter) = request.get("filter") {
                let resource = if agents { "workspaceId" } else { "projectId" };
                fields(
                    filter,
                    &[
                        "query",
                        "cwd",
                        resource,
                        "includeBackground",
                        "excludeSubagents",
                        "includeInternal",
                        "includeArchived",
                        "archivedOnly",
                    ],
                )?;
                for key in ["query", "cwd"] {
                    if let Some(value) = filter.get(key) {
                        bounded_text(value, 512, key == "query")?;
                    }
                }
                if let Some(value) = filter.get(resource) {
                    bounded_id(value)?;
                }
                for key in ["includeInternal", "includeArchived", "archivedOnly"] {
                    if let Some(flag) = filter.get(key) {
                        ensure!(
                            flag == false,
                            "private or archived directory views are unavailable"
                        );
                    }
                }
                if let Some(flag) = filter.get("includeBackground") {
                    ensure!(flag.is_boolean(), "invalid directory background filter");
                }
                if let Some(flag) = filter.get("excludeSubagents") {
                    ensure!(
                        agents && flag.is_boolean(),
                        "invalid directory subagent filter"
                    );
                }
            }
            if let Some(page) = request.get("page") {
                fields(page, &["limit", "cursor"])?;
                page_limit(&page["limit"])?;
                if let Some(cursor) = page.get("cursor") {
                    bounded_text(cursor, 2048, false)?;
                }
            }
            if let Some(sort) = request.get("sort") {
                let rows = sort
                    .as_array()
                    .filter(|rows| !rows.is_empty() && rows.len() <= 4)
                    .ok_or_else(|| anyhow::anyhow!("invalid directory sort"))?;
                let keys: &[&str] = if agents {
                    &["status_priority", "created_at", "updated_at", "title"]
                } else {
                    &["status_priority", "activity_at", "name", "project_id"]
                };
                let mut seen = std::collections::BTreeSet::new();
                for row in rows {
                    fields(row, &["key", "direction"])?;
                    let key = row["key"].as_str().unwrap_or_default();
                    ensure!(
                        keys.contains(&key)
                            && seen.insert(key)
                            && matches!(row["direction"].as_str(), Some("asc" | "desc")),
                        "invalid directory sort"
                    );
                }
            }
        }
        "fetch_agent_timeline_request" => {
            fields(
                request,
                &[
                    "type",
                    "requestId",
                    "agentId",
                    "cursor",
                    "direction",
                    "limit",
                    "projection",
                    "mergeWindow",
                    "wholeTurns",
                ],
            )?;
            bounded_id(&request["agentId"])?;
            if let Some(limit) = request.get("limit") {
                page_limit(limit)?;
            }
            if let Some(direction) = request.get("direction") {
                let has_cursor = request.get("cursor").is_some();
                ensure!(
                    match direction.as_str() {
                        Some("tail") => !has_cursor,
                        Some("before" | "after") => has_cursor,
                        _ => false,
                    },
                    "invalid timeline direction or cursor"
                );
            }
            if let Some(projection) = request.get("projection") {
                ensure!(
                    projection == "projected",
                    "raw timeline projection is unavailable"
                );
            }
            if let Some(whole) = request.get("wholeTurns") {
                ensure!(whole == false, "unbounded timeline view is unavailable");
            }
            if let Some(merge) = request.get("mergeWindow") {
                ensure!(merge.is_boolean(), "invalid timeline merge window");
            }
            if let Some(cursor) = request.get("cursor") {
                fields(cursor, &["epoch", "seq"])?;
                bounded_text(&cursor["epoch"], 152, false)?;
                ensure!(
                    cursor["seq"]
                        .as_u64()
                        .is_some_and(|seq| seq <= MAX_SAFE_INTEGER),
                    "invalid timeline cursor"
                );
            }
        }
        _ => anyhow::bail!("unsupported directory read"),
    }
    // Check size after structural bounds, before asking serde to allocate.
    ensure!(
        serde_json::to_vec(request)?.len() <= MAX_READ_REQUEST_BYTES,
        "directory read request is too large"
    );
    Ok(())
}

pub(crate) fn valid_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "invalid link identifier"
    );
    Ok(())
}

pub(crate) fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control),
        "invalid device name"
    );
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Invitation {
    pub(crate) host_id: String,
    pub(crate) relay: RelayEndpoint,
    pub(crate) key: [u8; 32],
    pub(crate) expires: i64,
    pub(crate) secret: String,
}

impl Invitation {
    pub(crate) fn encode(&self) -> Result<String> {
        Ok(format!(
            "{INVITE_PREFIX}{}",
            B64.encode(serde_json::to_vec(self)?)
        ))
    }
    pub(crate) fn decode(value: &str) -> Result<Self> {
        ensure!(value.len() <= 4096, "invitation is too long");
        let value = value
            .strip_prefix(INVITE_PREFIX)
            .ok_or_else(|| anyhow::anyhow!("invalid invitation format"))?;
        let invitation: Self = serde_json::from_slice(
            &B64.decode(value)
                .map_err(|_| anyhow::anyhow!("invalid invitation encoding"))?,
        )
        .map_err(|_| anyhow::anyhow!("invalid invitation fields"))?;
        valid_id(&invitation.host_id)?;
        ensure!(
            valid_secret(&invitation.secret),
            "invalid invitation secret"
        );
        Ok(invitation)
    }
}

pub(crate) fn new_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(crate) fn valid_secret(secret: &str) -> bool {
    secret.len() == 64 && secret.bytes().all(|v| v.is_ascii_hexdigit())
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Credentials {
    Redeem {
        secret: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_scope: Option<Scope>,
    },
    Device {
        id: String,
        secret: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Welcome {
    Grant {
        id: String,
        secret: String,
        scope: Scope,
        host_id: String,
    },
    Authenticated {
        scope: Scope,
        host_id: String,
    },
    Denied,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) id: Uuid,
    pub(crate) op: Operation,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Response {
    Result { id: Uuid, value: Value },
    Error { id: Uuid, code: String },
}
