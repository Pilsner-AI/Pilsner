//! Provider-independent swarm definitions and durable run records.

use crate::collaboration::CollaborationRole;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, VecDeque};

pub const SWARM_MAX_PARALLEL: u16 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmNodeKind {
    Analysis,
    Coding,
    Testing,
    Review,
    Git,
    Terminal,
    Browser,
    Provider,
    Evaluation,
    Approval,
    Artifact,
    Experiment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmRiskClass {
    R0,
    R1,
    R2,
    R3,
}

impl SwarmRiskClass {
    pub const fn level(self) -> u8 {
        match self {
            Self::R0 => 0,
            Self::R1 => 1,
            Self::R2 => 2,
            Self::R3 => 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmBudget {
    pub wall_clock_seconds: u64,
    pub provider_budget_cents: u64,
    pub max_parallel: u16,
    pub max_children: u16,
    pub max_depth: u16,
}

impl Default for SwarmBudget {
    fn default() -> Self {
        Self {
            wall_clock_seconds: 7_200,
            provider_budget_cents: 5_000,
            max_parallel: 16,
            max_children: 64,
            max_depth: 16,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmNode {
    pub id: String,
    pub title: String,
    pub kind: SwarmNodeKind,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub risk_class: SwarmRiskClass,
    #[serde(default)]
    pub max_attempts: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default)]
    pub required_artifacts: Vec<String>,
    #[serde(default)]
    pub topology: SwarmTopology,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_measurement: Option<PairedMeasurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_measurement: Option<HubMeasurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_agent: Option<PairedAgent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub reserved_cents: u64,
}

/// A Hub trigger pinned to an owner-reviewed Swarm schedule on its host.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HubSwarmSchedule {
    pub worker: uuid::Uuid,
    pub schedule_id: String,
    pub swarm_id: String,
    pub target_host_id: String,
    pub policy_revision: i64,
    pub definition_digest: String,
}

impl HubSwarmSchedule {
    pub fn valid(&self) -> bool {
        !self.worker.is_nil()
            && self
                .schedule_id
                .strip_prefix("sch_")
                .is_some_and(swarm_hex_id)
            && self
                .target_host_id
                .strip_prefix("srv_")
                .is_some_and(swarm_hex_id)
            && self.swarm_id.starts_with("swarm_")
            && self.swarm_id.len() > "swarm_".len()
            && swarm_identifier(&self.swarm_id)
            && self.policy_revision > 0
            && swarm_binding(&self.definition_digest)
    }
}

/// A fresh Hub lease proof for a specific immutable trigger revision.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HubSwarmBinding {
    pub run_id: uuid::Uuid,
    pub workspace: String,
    pub trigger: String,
    pub revision: i64,
    pub target: HubSwarmSchedule,
    pub expires_ms: i64,
}

fn swarm_hex_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// One reviewed Hub offer resolved against a fixed Research schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HubMeasurement {
    pub hub_origin: String,
    pub run_id: uuid::Uuid,
    pub workspace_id: String,
    pub worker_id: uuid::Uuid,
    pub schedule_id: String,
    pub trigger: String,
    pub revision: i64,
    pub expires_ms: i64,
}

/// A destination-owned measurement selected over an exact paired registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairedMeasurement {
    pub workspace_id: String,
    pub registration_id: String,
    pub binding: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub managed: bool,
}

/// A frozen agent step offered by the owner of the destination host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairedAgent {
    pub workspace_id: String,
    pub registration_id: String,
    pub swarm_id: String,
    pub binding: String,
}

impl SwarmNode {
    pub fn validate_hub_measurement(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (self.topology == SwarmTopology::Hub) == self.hub_measurement.is_some(),
            "Hub topology requires a reviewed measurement offer"
        );
        if let Some(offer) = &self.hub_measurement {
            use crate::experiment::HubExperimentSchedule;
            anyhow::ensure!(
                self.kind == SwarmNodeKind::Experiment
                    && self.risk_class.level() >= SwarmRiskClass::R2.level()
                    && self.max_attempts == 1
                    && self.agent_id.is_none()
                    && self.provider.is_none()
                    && self.prompt.is_none()
                    && self.paired_agent.is_none()
                    && self
                        .paired_measurement
                        .as_ref()
                        .is_none_or(|target| { target.workspace_id == offer.workspace_id })
                    && self.reserved_cents == 0
                    && swarm_identifier(&offer.hub_origin)
                    && !offer.run_id.is_nil()
                    && swarm_identifier(&offer.workspace_id)
                    && swarm_identifier(&offer.trigger)
                    && offer.revision > 0
                    && offer.expires_ms > 0
                    && HubExperimentSchedule {
                        worker: offer.worker_id,
                        schedule_id: offer.schedule_id.clone(),
                        experiment_id: self.experiment_id.clone().unwrap_or_default(),
                        target_host_id: self.host_id.clone().unwrap_or_default(),
                    }
                    .valid(),
                "Hub measurement requires one reviewed zero-spend experiment with an exact offer, host and schedule"
            );
        }
        Ok(())
    }

    fn has_agent_kind(&self) -> bool {
        matches!(
            self.kind,
            SwarmNodeKind::Analysis
                | SwarmNodeKind::Coding
                | SwarmNodeKind::Testing
                | SwarmNodeKind::Review
                | SwarmNodeKind::Provider
                | SwarmNodeKind::Evaluation
        )
    }

    pub fn validate_paired_agent(&self) -> anyhow::Result<()> {
        if let Some(target) = &self.paired_agent {
            anyhow::ensure!(
                self.has_agent_kind()
                    && self.topology == SwarmTopology::PairedHosts
                    && self.risk_class.level() >= SwarmRiskClass::R2.level()
                    && self.host_id.as_deref().is_some_and(swarm_identifier)
                    && self.agent_id.as_deref().is_some_and(swarm_identifier)
                    && self.provider.as_deref().is_some_and(swarm_identifier)
                    && (self.reserved_cents > 0 || self.provider.as_deref() == Some("mock"))
                    && self.max_attempts == 1
                    && self.prompt.is_none()
                    && self.experiment_id.is_none()
                    && self.paired_measurement.is_none()
                    && swarm_identifier(&target.workspace_id)
                    && swarm_identifier(&target.registration_id)
                    && swarm_identifier(&target.swarm_id)
                    && swarm_binding(&target.binding),
                "paired agent placement requires an exact host, registration, workflow, agent and provider, a bounded reservation and no local prompt"
            );
        }
        Ok(())
    }

    pub fn is_paired_placement(&self) -> bool {
        self.paired_measurement.is_some() || self.paired_agent.is_some()
    }

    pub fn is_paired_hub_measurement(&self) -> bool {
        self.hub_measurement.is_some() && self.paired_measurement.is_some()
    }

    pub fn validate_paired_measurement(&self) -> anyhow::Result<()> {
        if let Some(target) = &self.paired_measurement {
            anyhow::ensure!(
                self.kind == SwarmNodeKind::Experiment
                    && (self.topology == SwarmTopology::PairedHosts
                        || (self.topology == SwarmTopology::Hub
                            && self.hub_measurement.as_ref().is_some_and(|offer| {
                                offer.workspace_id == target.workspace_id
                            })))
                    && self.host_id.as_deref().is_some_and(swarm_identifier)
                    && self.experiment_id.as_deref().is_some_and(swarm_identifier)
                    && self.risk_class.level() >= SwarmRiskClass::R2.level()
                    && self.agent_id.is_none()
                    && self.provider.is_none()
                    && self.prompt.is_none()
                    && self.reserved_cents == 0
                    && swarm_identifier(&target.workspace_id)
                    && swarm_identifier(&target.registration_id)
                    && swarm_binding(&target.binding),
                "paired measurement requires a fixed host, experiment and registration, a valid binding, and no prompt or provider spending"
            );
            anyhow::ensure!(
                !target.managed || self.max_attempts == 1,
                "managed Research offers can dispatch one attempt"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum SwarmTopology {
    #[default]
    Local,
    HostPool,
    SelectedHosts,
    Hub,
    PairedHosts,
    Remote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmDefinition {
    pub id: String,
    pub workspace_id: String,
    pub owner_id: String,
    pub title: String,
    #[serde(default)]
    pub nodes: Vec<SwarmNode>,
    /// An ordered pair of pinned Codex reviewers. Absent on ordinary workflows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_review: Option<[SwarmReviewer; 2]>,
    #[serde(default)]
    pub budget: SwarmBudget,
    #[serde(default)]
    pub auto_approve_through: u8,
    #[serde(default)]
    pub evaluator_required: bool,
    pub created_at: String,
    pub updated_at: String,
}

pub fn swarm_binding(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl SwarmDefinition {
    pub fn is_change_review(&self) -> bool {
        self.read_only_review.is_some() || self.id.starts_with("swarm_review_")
    }

    pub fn validate_review(&self) -> anyhow::Result<()> {
        if !self.is_change_review() {
            return Ok(());
        }
        let Some(reviewers) = &self.read_only_review else {
            anyhow::bail!("prepare a new review with pinned models");
        };
        anyhow::ensure!(
            self.id.starts_with("swarm_review_")
                && self.nodes.len() == 2
                && self.nodes[0].prompt.is_some()
                && self.nodes[0].prompt == self.nodes[1].prompt
                && reviewers[0].agent_id != reviewers[1].agent_id
                && reviewers[0].model.to_lowercase() != reviewers[1].model.to_lowercase(),
            "a read-only review requires two distinct local reviewers and models"
        );
        for (node, reviewer) in self.nodes.iter().zip(reviewers) {
            anyhow::ensure!(
                node.kind == SwarmNodeKind::Review
                    && node.topology == SwarmTopology::Local
                    && node.host_id.is_none()
                    && !node.is_paired_placement()
                    && node.experiment_id.is_none()
                    && node.hub_measurement.is_none()
                    && node.agent_id.as_ref() == Some(&reviewer.agent_id)
                    && node.provider.as_deref() == Some("codex")
                    && reviewer.provider == "codex"
                    && !reviewer.model.is_empty()
                    && reviewer.model.len() <= 120
                    && reviewer.model.trim() == reviewer.model
                    && !reviewer.model.chars().any(char::is_control)
                    && node.depends_on.is_empty()
                    && node.max_attempts == 1,
                "invalid read-only reviewer binding"
            );
        }
        Ok(())
    }

    pub fn paired_agent_offer_node(&self) -> anyhow::Result<&SwarmNode> {
        let [node] = self.nodes.as_slice() else {
            anyhow::bail!("paired agent offer requires exactly one local agent step");
        };
        anyhow::ensure!(
            self.owner_id == "local-owner"
                && node.has_agent_kind()
                && node.topology == SwarmTopology::Local
                && node.host_id.is_none()
                && node.agent_id.is_some()
                && node.provider.is_some()
                && node.prompt.is_some()
                && node.experiment_id.is_none()
                && !node.is_paired_placement()
                && node.max_attempts == 1
                && (node.reserved_cents > 0 || node.provider.as_deref() == Some("mock")),
            "paired agent offer requires a single owner-authored local agent step"
        );
        Ok(node)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        self.validate_review()?;
        anyhow::ensure!(
            swarm_identifier(&self.id)
                && swarm_identifier(&self.workspace_id)
                && swarm_identifier(&self.owner_id),
            "swarm identity is required"
        );
        anyhow::ensure!(
            !self.title.trim().is_empty() && self.title.len() <= 256,
            "invalid swarm title"
        );
        anyhow::ensure!(
            self.nodes.len() <= self.budget.max_children as usize
                && self.budget.max_children <= 256,
            "swarm child limit exceeded"
        );
        anyhow::ensure!(
            self.budget.max_parallel > 0 && self.budget.max_parallel <= 256,
            "invalid parallel limit"
        );
        anyhow::ensure!(
            self.auto_approve_through <= 3,
            "invalid swarm approval threshold"
        );
        anyhow::ensure!(
            (1..=64).contains(&self.budget.max_depth)
                && (1..=86_400).contains(&self.budget.wall_clock_seconds)
                && self.budget.provider_budget_cents <= 10_000_000,
            "invalid swarm budget"
        );
        let ids: BTreeSet<_> = self.nodes.iter().map(|node| node.id.as_str()).collect();
        anyhow::ensure!(
            ids.len() == self.nodes.len() && !ids.contains(""),
            "duplicate swarm node ID"
        );
        let mut hub_offers = BTreeSet::new();
        for node in &self.nodes {
            node.validate_hub_measurement()?;
            if let Some(offer) = &node.hub_measurement {
                anyhow::ensure!(
                    (node.is_paired_hub_measurement() || offer.workspace_id == self.workspace_id)
                        && hub_offers.insert((offer.worker_id, offer.run_id)),
                    "local Hub measurements must match the workflow workspace; Hub offers cannot be reused"
                );
            }
            node.validate_paired_measurement()?;
            node.validate_paired_agent()?;
            anyhow::ensure!(
                swarm_identifier(&node.id)
                    && !node.title.trim().is_empty()
                    && node.title.len() <= 256
                    && [
                        &node.agent_id,
                        &node.host_id,
                        &node.provider,
                        &node.experiment_id
                    ]
                    .into_iter()
                    .all(|value| value.as_deref().is_none_or(swarm_identifier))
                    && node.required_artifacts.len() <= 32
                    && node
                        .required_artifacts
                        .iter()
                        .all(|kind| swarm_identifier(kind))
                    && node
                        .required_artifacts
                        .iter()
                        .collect::<BTreeSet<_>>()
                        .len()
                        == node.required_artifacts.len()
                    && node.depends_on.iter().collect::<BTreeSet<_>>().len()
                        == node.depends_on.len(),
                "invalid swarm node fields or duplicate requirements"
            );
            anyhow::ensure!(
                node.prompt
                    .as_ref()
                    .is_none_or(|prompt| !prompt.trim().is_empty()
                        && prompt.len() <= 16 * 1024
                        && !prompt.contains('\0'))
                    && node.reserved_cents <= self.budget.provider_budget_cents,
                "invalid swarm node prompt or budget reservation"
            );
            anyhow::ensure!(
                node.max_attempts.clamp(1, 3) == node.max_attempts,
                "invalid node retry limit"
            );
            anyhow::ensure!(
                node.kind != SwarmNodeKind::Experiment
                    || node
                        .experiment_id
                        .as_deref()
                        .is_some_and(|id| !id.is_empty()),
                "experiment swarm nodes require an experiment ID"
            );
            if node.kind == SwarmNodeKind::Approval {
                anyhow::ensure!(
                    node.agent_id.is_none()
                        && node.provider.is_none()
                        && node.experiment_id.is_none()
                        && node.reserved_cents == 0
                        && node.topology == SwarmTopology::Local
                        && node.host_id.is_none(),
                    "an approval node cannot start work or reserve provider spend"
                );
            }
            for dependency in &node.depends_on {
                anyhow::ensure!(
                    dependency != &node.id && ids.contains(dependency.as_str()),
                    "invalid swarm dependency"
                );
            }
        }
        let mut indegree: HashMap<&str, usize> = self
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), 0))
            .collect();
        let mut outgoing: HashMap<&str, Vec<&str>> = HashMap::new();
        for node in &self.nodes {
            for dependency in &node.depends_on {
                *indegree.get_mut(node.id.as_str()).expect("validated node") += 1;
                outgoing
                    .entry(dependency.as_str())
                    .or_default()
                    .push(node.id.as_str());
            }
        }
        let mut ready: VecDeque<&str> = indegree
            .iter()
            .filter_map(|(id, degree)| (*degree == 0).then_some(*id))
            .collect();
        let mut visited = 0;
        let mut depth = HashMap::new();
        while let Some(id) = ready.pop_front() {
            visited += 1;
            let next_depth = depth.get(id).copied().unwrap_or(1) + 1;
            anyhow::ensure!(
                next_depth - 1 <= usize::from(self.budget.max_depth),
                "swarm depth limit exceeded"
            );
            for next in outgoing.get(id).into_iter().flatten() {
                let depth = depth.entry(*next).or_insert(1);
                *depth = (*depth).max(next_depth);
                let degree = indegree.get_mut(next).expect("validated node");
                *degree -= 1;
                if *degree == 0 {
                    ready.push_back(next);
                }
            }
        }
        anyhow::ensure!(visited == self.nodes.len(), "swarm graph contains a cycle");
        Ok(())
    }
}

pub fn swarm_identifier(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwarmRunStatus {
    Draft,
    Queued,
    Running,
    Paused,
    Failed,
    Completed,
    Canceled,
}

impl SwarmRunStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Failed | Self::Completed | Self::Canceled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmRun {
    pub id: String,
    pub swarm_id: String,
    pub status: SwarmRunStatus,
    pub revision: i64,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub spent_seconds: u64,
    pub spent_cents: u64,
    pub active_children: u16,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmReviewer {
    pub agent_id: String,
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmAttempt {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub attempt: u8,
    pub status: String,
    pub failure_reason: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmHandoffStatus {
    pub node_id: String,
    pub attempt_id: String,
    pub stage: SwarmHandoffStage,
    pub handed_off_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SwarmHandoffStage {
    WaitingEvidence,
    Completed,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SwarmPolicy {
    pub provider_allowlist: Vec<String>,
    pub host_allowlist: Vec<String>,
    pub network_allowed: bool,
    pub external_destinations: Vec<String>,
    pub require_two_person_r3: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_parent_review: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_paired_run_creation: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_paired_draft_creation: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_paired_agent_requests: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmParentReview {
    pub approval_id: String,
    pub attempt_id: String,
    pub run_id: String,
    pub child_agent_id: String,
    pub node_kind: SwarmNodeKind,
    pub risk_class: SwarmRiskClass,
    pub provider: String,
    pub reserved_cents: u64,
    pub run_revision: i64,
    pub policy_revision: i64,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmParentDecision {
    pub review: SwarmParentReview,
    pub approve: bool,
    pub reason: String,
}

impl SwarmPolicy {
    pub fn validate(&self) -> anyhow::Result<()> {
        for list in [
            &self.provider_allowlist,
            &self.host_allowlist,
            &self.external_destinations,
        ] {
            anyhow::ensure!(
                list.len() <= 128
                    && list.iter().all(|item| swarm_identifier(item))
                    && list.iter().collect::<BTreeSet<_>>().len() == list.len(),
                "invalid swarm policy allowlist"
            );
        }
        Ok(())
    }

    pub fn admit_node(&self, node: &SwarmNode) -> anyhow::Result<()> {
        node.validate_hub_measurement()?;
        node.validate_paired_measurement()?;
        node.validate_paired_agent()?;
        if node.topology != SwarmTopology::Local || node.host_id.is_some() {
            anyhow::ensure!(
                node.host_id
                    .as_ref()
                    .is_some_and(|id| self.host_allowlist.contains(id)),
                "nonlocal or named swarm hosts require a fixed allowlisted host"
            );
        }
        anyhow::ensure!(
            (node.agent_id.is_none() && node.provider.is_none())
                || node
                    .provider
                    .as_ref()
                    .is_some_and(|id| self.provider_allowlist.contains(id)),
            "swarm provider must be fixed and allowlisted by policy"
        );
        Ok(())
    }
}

/// Identity and role resolved by the host, never deserialized from a client request.
#[derive(Debug, Clone)]
pub struct SwarmActor {
    pub id: String,
    pub role: CollaborationRole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwarmControl {
    Pause,
    Resume,
    Cancel,
    Retry { node_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmDispatch {
    pub attempt: SwarmAttempt,
    pub node: SwarmNode,
    pub read_only_reviewer: Option<SwarmReviewer>,
    pub workspace_id: String,
    pub policy: SwarmPolicy,
    pub policy_revision: i64,
    pub deadline_at: String,
    pub reserved_cents: u64,
}

#[derive(Debug, Clone)]
pub struct SwarmClaim {
    pub attempt_id: String,
    pub expected_run_revision: i64,
    pub expected_policy_revision: i64,
    pub worker_id: String,
    pub reserved_cents: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmDeviceGrant {
    pub device_id: String,
    pub membership_id: String,
    pub membership_revision: i64,
}

#[derive(Debug, Clone)]
pub struct SwarmHumanHandoff {
    pub attempt_id: String,
    pub expected_run_revision: i64,
    pub expected_policy_revision: i64,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct SwarmReassignment {
    pub attempt_id: String,
    pub expected_run_revision: i64,
    pub expected_policy_revision: i64,
    pub agent_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmAttemptResult {
    pub success: bool,
    pub spent_cents: u64,
    pub failure_reason: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub metrics: std::collections::BTreeMap<String, i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmArtifactInput {
    pub kind: String,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwarmEvaluationInput {
    pub rubric: String,
    pub score: Option<u16>,
    pub passed: bool,
    pub blocking: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmApproval {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub risk_class: SwarmRiskClass,
    pub action: String,
    pub requested_scope: String,
    pub status: String,
    pub actor_id: Option<String>,
    pub reason: Option<String>,
    pub expires_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmEvaluation {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub rubric: String,
    pub score: Option<u16>,
    pub passed: bool,
    pub blocking: bool,
    pub reason: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmArtifact {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub kind: String,
    pub title: String,
    pub digest: String,
    pub provenance: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(nodes: Vec<SwarmNode>) -> SwarmDefinition {
        SwarmDefinition {
            id: "swarm".into(),
            read_only_review: None,
            workspace_id: "workspace".into(),
            owner_id: "owner".into(),
            title: "Ship feature".into(),
            nodes,
            budget: SwarmBudget::default(),
            auto_approve_through: 2,
            evaluator_required: true,
            created_at: "now".into(),
            updated_at: "now".into(),
        }
    }

    #[test]
    fn validates_dag_and_rejects_cycles() {
        assert!(
            definition(vec![
                SwarmNode {
                    id: "a".into(),
                    title: "A".into(),
                    kind: SwarmNodeKind::Analysis,
                    depends_on: vec![],
                    risk_class: SwarmRiskClass::R0,
                    max_attempts: 3,
                    agent_id: None,
                    host_id: None,
                    required_artifacts: vec![],
                    topology: SwarmTopology::Local,
                    provider: None,
                    experiment_id: None,
                    paired_measurement: None,
                    hub_measurement: None,
                    paired_agent: None,
                    prompt: None,
                    reserved_cents: 0,
                },
                SwarmNode {
                    id: "b".into(),
                    title: "B".into(),
                    kind: SwarmNodeKind::Testing,
                    depends_on: vec!["a".into()],
                    risk_class: SwarmRiskClass::R1,
                    max_attempts: 3,
                    agent_id: None,
                    host_id: None,
                    required_artifacts: vec![],
                    topology: SwarmTopology::Local,
                    provider: None,
                    experiment_id: None,
                    paired_measurement: None,
                    hub_measurement: None,
                    paired_agent: None,
                    prompt: None,
                    reserved_cents: 0,
                }
            ])
            .validate()
            .is_ok()
        );
        let mut cyclic = definition(vec![
            SwarmNode {
                id: "a".into(),
                title: "A".into(),
                kind: SwarmNodeKind::Analysis,
                depends_on: vec!["b".into()],
                risk_class: SwarmRiskClass::R0,
                max_attempts: 3,
                agent_id: None,
                host_id: None,
                required_artifacts: vec![],
                topology: SwarmTopology::Local,
                provider: None,
                experiment_id: None,
                paired_measurement: None,
                hub_measurement: None,
                paired_agent: None,
                prompt: None,
                reserved_cents: 0,
            },
            SwarmNode {
                id: "b".into(),
                title: "B".into(),
                kind: SwarmNodeKind::Testing,
                depends_on: vec!["a".into()],
                risk_class: SwarmRiskClass::R1,
                max_attempts: 3,
                agent_id: None,
                host_id: None,
                required_artifacts: vec![],
                topology: SwarmTopology::Local,
                provider: None,
                experiment_id: None,
                paired_measurement: None,
                hub_measurement: None,
                paired_agent: None,
                prompt: None,
                reserved_cents: 0,
            },
        ]);
        assert!(cyclic.validate().is_err());
        cyclic.nodes[1].depends_on = vec!["missing".into()];
        assert!(cyclic.validate().is_err());
    }
}
