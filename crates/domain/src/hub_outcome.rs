//! Narrow terminal workflow status exchanged between an enrolled worker and Hub.
use crate::{experiment::HubExperimentSchedule, swarm::HubSwarmSchedule};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowKind {
    Research,
    Swarm,
}

impl WorkflowKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Swarm => "swarm",
        }
    }

    pub fn valid_local_run(self, id: &str) -> bool {
        let (prefix, length) = match self {
            Self::Research => ("exprun_schedule_", 64),
            Self::Swarm => ("swarmrun_", 32),
        };
        id.strip_prefix(prefix).is_some_and(|hex| {
            hex.len() == length
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowOutcome {
    Completed,
    Discarded,
    Failed,
    Canceled,
}

impl WorkflowOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Discarded => "discarded",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingOutcome {
    pub run_id: Uuid,
    pub kind: WorkflowKind,
    pub local_run_id: String,
    pub workspace: String,
    pub trigger: String,
    pub revision: i64,
    pub target: OutcomeTarget,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeTarget {
    Research(HubExperimentSchedule),
    Swarm(HubSwarmSchedule),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutcomeReport {
    pub local_run_id: String,
    pub outcome: WorkflowOutcome,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowNotice {
    ReviewNeeded,
    BudgetExhausted,
    EvaluatorBlocked,
}

impl WorkflowNotice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReviewNeeded => "review_needed",
            Self::BudgetExhausted => "budget_exhausted",
            Self::EvaluatorBlocked => "evaluator_blocked",
        }
    }

    pub const fn bit(self) -> i64 {
        match self {
            Self::ReviewNeeded => 1,
            Self::BudgetExhausted => 2,
            Self::EvaluatorBlocked => 4,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NoticeReport {
    pub local_run_id: String,
    pub notice: WorkflowNotice,
}
