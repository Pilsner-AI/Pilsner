//! Rust-native, bounded experiment contracts shared by the GUI, daemon and Hub.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExperimentMetricDirection {
    LowerIsBetter,
    HigherIsBetter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExperimentHostTarget {
    Local,
    Ssh,
    Vpn,
    Paired,
    Hub,
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExperimentRunStatus {
    Draft,
    Preparing,
    Running,
    Evaluating,
    Kept,
    Discarded,
    Crashed,
    Paused,
    Canceled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExperimentDecision {
    Keep,
    Discard,
    Crash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentBudget {
    pub wall_clock_seconds: u64,
    pub provider_budget_cents: u64,
    pub compute_seconds: u64,
    pub max_attempts: u16,
    pub max_artifact_bytes: u64,
}

impl Default for ExperimentBudget {
    fn default() -> Self {
        Self {
            wall_clock_seconds: 1_800,
            provider_budget_cents: 5_000,
            compute_seconds: 1_800,
            max_attempts: 32,
            max_artifact_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentEvaluator {
    pub command: String,
    pub metric_name: String,
    pub direction: ExperimentMetricDirection,
    pub target_value: Option<String>,
    pub tolerance: Option<String>,
    pub version: String,
    pub protected_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentDefinition {
    pub id: String,
    pub workspace_id: String,
    pub owner_id: String,
    pub title: String,
    pub objective: String,
    pub hypothesis: String,
    pub baseline_commit: String,
    pub target_host_id: Option<String>,
    pub topology: ExperimentHostTarget,
    pub allowed_paths: Vec<String>,
    pub allowed_commands: Vec<String>,
    pub provider_allowlist: Vec<String>,
    pub budget: ExperimentBudget,
    pub evaluator: ExperimentEvaluator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep: Option<ExperimentSweep>,
    pub created_at: String,
    pub updated_at: String,
}

impl ExperimentDefinition {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.id.is_empty() && !self.workspace_id.is_empty(),
            "experiment identity is required"
        );
        anyhow::ensure!(
            !self.title.trim().is_empty() && self.title.len() <= 256,
            "invalid experiment title"
        );
        anyhow::ensure!(
            !self.objective.trim().is_empty() && self.objective.len() <= 8_192,
            "invalid experiment objective"
        );
        anyhow::ensure!(
            !self.baseline_commit.trim().is_empty() && self.baseline_commit.len() <= 256,
            "experiment baseline is required"
        );
        anyhow::ensure!(
            !self.evaluator.command.trim().is_empty(),
            "experiment evaluator command is required"
        );
        anyhow::ensure!(
            !self.evaluator.metric_name.trim().is_empty(),
            "experiment metric name is required"
        );
        anyhow::ensure!(
            !self.evaluator.version.trim().is_empty(),
            "experiment evaluator version is required"
        );
        anyhow::ensure!(
            (1..=604_800).contains(&self.budget.wall_clock_seconds)
                && (1..=604_800).contains(&self.budget.compute_seconds),
            "experiment time limits must be within one week"
        );
        if let Some(target) = &self.evaluator.target_value {
            finite_metric(target)?;
        }
        if let Some(tolerance) = &self.evaluator.tolerance {
            anyhow::ensure!(
                finite_metric(tolerance)? >= 0.0,
                "negative metric tolerance"
            );
        }
        anyhow::ensure!(
            self.budget.max_attempts > 0 && self.budget.max_attempts <= 1_024,
            "invalid experiment attempt limit"
        );
        anyhow::ensure!(
            (1..=1_073_741_824).contains(&self.budget.max_artifact_bytes),
            "experiment artifact budget is required"
        );
        let protected: BTreeSet<_> = self
            .evaluator
            .protected_paths
            .iter()
            .map(String::as_str)
            .collect();
        anyhow::ensure!(
            protected.len() == self.evaluator.protected_paths.len(),
            "duplicate protected path"
        );
        for path in &self.evaluator.protected_paths {
            anyhow::ensure!(
                valid_workspace_relative_path(path),
                "protected paths must be workspace-relative"
            );
        }
        for path in &self.allowed_paths {
            anyhow::ensure!(
                valid_workspace_relative_path(path),
                "allowed paths must be workspace-relative"
            );
            anyhow::ensure!(
                !protected.iter().any(|item| {
                    let input = std::path::Path::new(path);
                    let protected = std::path::Path::new(item);
                    protected.starts_with(input) || input.starts_with(protected)
                }),
                "evaluator paths cannot be experiment writable paths"
            );
        }
        if let Some(sweep) = &self.sweep {
            sweep.validate(self)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExperimentSweep {
    pub path: String,
    pub find: String,
    pub replacements: Vec<String>,
}

pub const BUN_EVALUATOR_PREFIX: &str = "bun ";

impl ExperimentSweep {
    pub fn validate(&self, definition: &ExperimentDefinition) -> anyhow::Result<()> {
        anyhow::ensure!(
            definition.topology == ExperimentHostTarget::Local
                && definition
                    .target_host_id
                    .as_ref()
                    .is_some_and(|v| !v.trim().is_empty())
                && definition.provider_allowlist.is_empty()
                && definition.budget.provider_budget_cents == 0
                && definition.allowed_commands == [definition.evaluator.command.as_str()]
                && (definition.evaluator.command == "pilsner:source-bytes"
                    || definition.evaluator.command.starts_with("python3 ")
                    || definition
                        .evaluator
                        .command
                        .starts_with(BUN_EVALUATOR_PREFIX)),
            "a parameter sweep requires a bound host and a single approved evaluator"
        );
        anyhow::ensure!(
            valid_workspace_relative_path(&self.path)
                && self.path.len() <= 512
                && definition.allowed_paths.contains(&self.path)
                && !definition
                    .evaluator
                    .protected_paths
                    .iter()
                    .any(
                        |protected| std::path::Path::new(&self.path).starts_with(protected)
                            || std::path::Path::new(protected).starts_with(&self.path)
                    ),
            "select an explicit input file outside the protected evaluator"
        );
        let literal = |value: &str| {
            !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        };
        anyhow::ensure!(
            literal(&self.find)
                && (1..=12).contains(&self.replacements.len())
                && self
                    .replacements
                    .iter()
                    .all(|v| literal(v) && v != &self.find)
                && self.replacements.iter().collect::<BTreeSet<_>>().len()
                    == self.replacements.len(),
            "choose one original literal and 1 to 12 distinct single-line alternatives of at most 256 bytes"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExperimentTrial {
    pub value: String,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExperimentSweepResult {
    pub source_commit: String,
    pub trials: Vec<ExperimentTrial>,
    /// Zero denotes the unmodified control, including an ambiguous best score.
    pub selected: usize,
}

impl ExperimentSweepResult {
    pub fn from_trials(
        definition: &ExperimentDefinition,
        source_commit: String,
        trials: Vec<ExperimentTrial>,
    ) -> anyhow::Result<Self> {
        let mut result = Self {
            source_commit,
            trials,
            selected: 0,
        };
        result.selected = result.winner(definition)?;
        Ok(result)
    }

    pub fn validate(&self, definition: &ExperimentDefinition) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.winner(definition)? == self.selected,
            "incorrect sweep selection"
        );
        Ok(())
    }

    fn winner(&self, definition: &ExperimentDefinition) -> anyhow::Result<usize> {
        definition.validate()?;
        let sweep = definition
            .sweep
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("missing sweep contract"))?;
        anyhow::ensure!(
            matches!(self.source_commit.len(), 40 | 64)
                && self.source_commit.bytes().all(|b| b.is_ascii_hexdigit())
                && self.trials.len() == sweep.replacements.len() + 1,
            "invalid sweep source or missing trial"
        );
        let mut seen = BTreeSet::new();
        let mut best = 0;
        let mut optimum = finite_metric(&self.trials[0].value)?;
        let mut tied = false;
        for (i, trial) in self.trials.iter().enumerate() {
            anyhow::ensure!(
                trial.digest.len() == 64
                    && trial.digest.bytes().all(|b| b.is_ascii_hexdigit())
                    && seen.insert(trial.digest.to_ascii_lowercase()),
                "missing or duplicate sweep digest"
            );
            let value = finite_metric(&trial.value)?;
            if i == 0 {
                continue;
            }
            let better = match definition.evaluator.direction {
                ExperimentMetricDirection::LowerIsBetter => value < optimum,
                ExperimentMetricDirection::HigherIsBetter => value > optimum,
            };
            if better {
                optimum = value;
                best = i;
                tied = false;
            } else if value == optimum {
                tied = true;
            }
        }
        Ok(if tied { 0 } else { best })
    }
}

/// Versioned handoff envelope for a non-local experiment host adapter. The
/// supervisor signs or otherwise authorizes this envelope before sending it;
/// an adapter must never infer policy from an unversioned experiment row.
pub const EXPERIMENT_DISPATCH_PROTOCOL_V1: u16 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentDispatchRequest {
    pub protocol: u16,
    pub request_id: String,
    pub experiment_id: String,
    pub run_id: String,
    pub workspace_id: String,
    pub target_host_id: String,
    pub topology: ExperimentHostTarget,
    pub baseline_commit: String,
    pub allowed_paths: Vec<String>,
    pub allowed_commands: Vec<String>,
    pub provider_allowlist: Vec<String>,
    pub budget: ExperimentBudget,
    pub evaluator: ExperimentEvaluator,
    pub expected_run_revision: i64,
}

impl ExperimentDispatchRequest {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.protocol == EXPERIMENT_DISPATCH_PROTOCOL_V1,
            "unsupported experiment dispatch protocol"
        );
        for (label, value) in [
            ("request ID", &self.request_id),
            ("experiment ID", &self.experiment_id),
            ("run ID", &self.run_id),
            ("workspace ID", &self.workspace_id),
            ("target host ID", &self.target_host_id),
            ("baseline commit", &self.baseline_commit),
        ] {
            anyhow::ensure!(
                !value.trim().is_empty() && value.len() <= 512,
                "invalid experiment {label}"
            );
        }
        anyhow::ensure!(
            self.topology != ExperimentHostTarget::Local,
            "remote dispatch requires a non-local topology"
        );
        anyhow::ensure!(
            self.expected_run_revision >= 0,
            "invalid expected run revision"
        );
        anyhow::ensure!(
            self.budget.max_attempts > 0,
            "remote experiment attempt budget is required"
        );
        anyhow::ensure!(
            !self.evaluator.command.trim().is_empty(),
            "remote evaluator command is required"
        );
        for path in &self.allowed_paths {
            anyhow::ensure!(
                valid_workspace_relative_path(path),
                "remote allowed paths must be workspace-relative"
            );
        }
        for command in &self.allowed_commands {
            anyhow::ensure!(
                !command.trim().is_empty() && command.len() <= 512,
                "invalid remote allowed command"
            );
        }
        Ok(())
    }
}

fn valid_workspace_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && !path.starts_with('/')
        && !path.ends_with('/')
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment.eq_ignore_ascii_case(".git")
        })
}

pub fn finite_metric(text: &str) -> anyhow::Result<f64> {
    anyhow::ensure!(text.len() <= 64, "metric value too long");
    let value: f64 = text
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid numeric metric"))?;
    anyhow::ensure!(value.is_finite(), "metric must be finite");
    Ok(value)
}

impl ExperimentEvaluator {
    pub fn measured_target_met(&self, value: &str) -> anyhow::Result<bool> {
        let actual = finite_metric(value)?;
        let tolerance = self
            .tolerance
            .as_deref()
            .map(finite_metric)
            .transpose()?
            .unwrap_or(0.0);
        anyhow::ensure!(tolerance >= 0.0, "negative metric tolerance");
        let Some(target) = &self.target_value else {
            return Ok(true);
        };
        let target = finite_metric(target)?;
        let lower = self.direction == ExperimentMetricDirection::LowerIsBetter;
        let bound = if lower {
            target + tolerance
        } else {
            target - tolerance
        };
        anyhow::ensure!(bound.is_finite(), "invalid metric threshold");
        Ok(if lower {
            actual <= bound
        } else {
            actual >= bound
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentRun {
    pub id: String,
    pub experiment_id: String,
    pub status: ExperimentRunStatus,
    pub revision: i64,
    pub baseline_commit: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub spent_seconds: u64,
    pub spent_cents: u64,
    pub attempt_count: u16,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentAttempt {
    pub id: String,
    pub run_id: String,
    pub attempt: u16,
    pub status: String,
    pub candidate_revision: Option<String>,
    pub metric_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep_result: Option<ExperimentSweepResult>,
    pub decision: Option<ExperimentDecision>,
    pub failure_reason: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentMetric {
    pub id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub name: String,
    pub value: String,
    pub direction: ExperimentMetricDirection,
    pub evaluator_version: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentArtifact {
    pub id: String,
    pub run_id: String,
    pub attempt_id: Option<String>,
    pub kind: String,
    pub title: String,
    pub digest: String,
    pub provenance: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentDecisionRecord {
    pub id: String,
    pub run_id: String,
    pub decision: ExperimentDecision,
    pub reason: String,
    pub actor_id: String,
    pub idempotency_key: String,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition() -> ExperimentDefinition {
        ExperimentDefinition {
            id: "experiment_1".into(),
            workspace_id: "workspace_1".into(),
            owner_id: "owner".into(),
            title: "Tune search ranking".into(),
            objective: "Lower the benchmark score".into(),
            hypothesis: "A smaller index improves recall".into(),
            baseline_commit: "abc123".into(),
            sweep: None,
            target_host_id: Some("host_1".into()),
            topology: ExperimentHostTarget::Ssh,
            allowed_paths: vec!["src".into()],
            allowed_commands: vec!["cargo test".into()],
            provider_allowlist: vec!["codex".into()],
            budget: ExperimentBudget::default(),
            evaluator: ExperimentEvaluator {
                command: "cargo test bench".into(),
                metric_name: "score".into(),
                direction: ExperimentMetricDirection::LowerIsBetter,
                target_value: None,
                tolerance: None,
                version: "v1".into(),
                protected_paths: vec!["tests".into()],
            },
            created_at: "now".into(),
            updated_at: "now".into(),
        }
    }

    #[test]
    fn sweep_requires_declared_inputs_and_a_single_strict_winner() -> anyhow::Result<()> {
        let mut plan = definition();
        plan.topology = ExperimentHostTarget::Local;
        plan.budget.provider_budget_cents = 0;
        plan.provider_allowlist.clear();
        plan.allowed_paths = vec!["src/options.txt".into()];
        plan.evaluator.command = "python3 tests/evaluate.py".into();
        plan.allowed_commands = vec![plan.evaluator.command.clone()];
        plan.evaluator.protected_paths = vec!["tests/evaluate.py".into()];
        plan.sweep = Some(ExperimentSweep {
            path: "src/options.txt".into(),
            find: "limit=8".into(),
            replacements: vec!["limit=4".into(), "limit=16".into()],
        });
        let select = |plan: &ExperimentDefinition, values: &[&str]| {
            let trials = values
                .iter()
                .enumerate()
                .map(|(i, value)| ExperimentTrial {
                    value: (*value).into(),
                    digest: format!("{i:064x}"),
                })
                .collect();
            ExperimentSweepResult::from_trials(plan, "a".repeat(40), trials)
        };
        let mut won = select(&plan, &["4", "2", "5"])?;
        assert_eq!(won.selected, 1);
        won.selected = 2;
        assert!(won.validate(&plan).is_err());
        assert_eq!(select(&plan, &["1", "2", "3"])?.selected, 0);
        assert_eq!(select(&plan, &["4", "2", "2"])?.selected, 0);
        assert!(select(&plan, &["1", "3"]).is_err());
        assert!(select(&plan, &["1", "NaN", "4"]).is_err());
        plan.evaluator.direction = ExperimentMetricDirection::HigherIsBetter;
        assert_eq!(select(&plan, &["4", "2", "5"])?.selected, 2);
        let mut invalid = plan.clone();
        invalid.sweep.as_mut().unwrap().path = "tests/evaluate.py".into();
        assert!(invalid.validate().is_err());
        invalid.sweep.as_mut().unwrap().path = "src/another.txt".into();
        assert!(invalid.validate().is_err());
        plan.sweep
            .as_mut()
            .unwrap()
            .replacements
            .push("limit=4".into());
        assert!(plan.validate().is_err());
        Ok(())
    }

    #[test]
    fn validates_experiment_boundaries() {
        assert!(definition().validate().is_ok());
        let mut invalid = definition();
        invalid.allowed_paths = vec!["tests".into()];
        assert!(invalid.validate().is_err());
        invalid.allowed_paths = vec!["/tmp".into()];
        assert!(invalid.validate().is_err());
        invalid.allowed_paths = vec!["src/../tests".into()];
        assert!(invalid.validate().is_err());
        for path in [
            "tests/data",
            "dir\\..\\tests",
            ".Git/config",
            "a\nb",
            "C:/foo",
        ] {
            invalid.allowed_paths = vec![path.into()];
            assert!(invalid.validate().is_err(), "{path}");
        }
        invalid.allowed_paths = vec!["src".into()];
        invalid.evaluator.protected_paths = vec!["src/bench.py".into()];
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn measurement_requires_a_finite_directional_target() {
        let mut evaluator = definition().evaluator;
        evaluator.direction = ExperimentMetricDirection::HigherIsBetter;
        evaluator.target_value = Some("9".into());
        evaluator.tolerance = Some("0.5".into());
        assert!(evaluator.measured_target_met("8.5").unwrap());
        assert!(!evaluator.measured_target_met("8.4").unwrap());
        evaluator.direction = ExperimentMetricDirection::LowerIsBetter;
        assert!(evaluator.measured_target_met("9.5").unwrap());
        assert!(!evaluator.measured_target_met("9.6").unwrap());
        for invalid in ["", "inf", "NaN", "9 10", "1e1000"] {
            assert!(evaluator.measured_target_met(invalid).is_err());
        }
        evaluator.tolerance = Some("-1".into());
        assert!(evaluator.measured_target_met("5").is_err());
    }
}

/// An immutable Hub trigger target. The host must verify the live worker lease
/// and resolve the exact target against an owner-created local schedule.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HubExperimentSchedule {
    pub worker: uuid::Uuid,
    pub schedule_id: String,
    pub experiment_id: String,
    pub target_host_id: String,
}

impl HubExperimentSchedule {
    pub fn valid_schedule_id(value: &str) -> bool {
        hub_experiment_id(value, "sch_")
    }

    pub fn valid(&self) -> bool {
        !self.worker.is_nil()
            && Self::valid_schedule_id(&self.schedule_id)
            && !self.experiment_id.is_empty()
            && self.experiment_id.len() <= 128
            && self
                .experiment_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && hub_experiment_id(&self.target_host_id, "srv_")
    }
}

fn hub_experiment_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HubExperimentBinding {
    pub run_id: uuid::Uuid,
    pub workspace: String,
    pub target: HubExperimentSchedule,
    pub expires_ms: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HubExperimentDispatch {
    pub run_id: uuid::Uuid,
    pub lease_token: String,
    pub workspace: String,
    pub target: HubExperimentSchedule,
}
