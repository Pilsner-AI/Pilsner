//! Provider-independent swarm definitions and durable run records.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, VecDeque};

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
    #[serde(default)]
    pub budget: SwarmBudget,
    #[serde(default)]
    pub auto_approve_through: u8,
    #[serde(default)]
    pub evaluator_required: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl SwarmDefinition {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.id.is_empty() && !self.workspace_id.is_empty(),
            "swarm identity is required"
        );
        anyhow::ensure!(
            !self.title.trim().is_empty() && self.title.len() <= 256,
            "invalid swarm title"
        );
        anyhow::ensure!(
            self.nodes.len() <= self.budget.max_children as usize,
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
        let ids: BTreeSet<_> = self.nodes.iter().map(|node| node.id.as_str()).collect();
        anyhow::ensure!(
            ids.len() == self.nodes.len() && !ids.contains(""),
            "duplicate swarm node ID"
        );
        for node in &self.nodes {
            anyhow::ensure!(
                node.max_attempts.clamp(1, 3) == node.max_attempts,
                "invalid node retry limit"
            );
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
        while let Some(id) = ready.pop_front() {
            visited += 1;
            for next in outgoing.get(id).into_iter().flatten() {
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
pub struct SwarmArtifact {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub kind: String,
    pub title: String,
    pub digest: String,
    pub provenance: String,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(nodes: Vec<SwarmNode>) -> SwarmDefinition {
        SwarmDefinition {
            id: "swarm".into(),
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
                    required_artifacts: vec![]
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
                    required_artifacts: vec![]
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
            },
        ]);
        assert!(cyclic.validate().is_err());
        cyclic.nodes[1].depends_on = vec!["missing".into()];
        assert!(cyclic.validate().is_err());
    }
}
