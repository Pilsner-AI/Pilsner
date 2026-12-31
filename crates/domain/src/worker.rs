//! Versioned contracts for sandboxed user-language workers and typed artifacts.
//! The daemon owns admission and lifecycle; adapters only receive this bounded
//! request and return typed output.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const MAX_COMMAND_BYTES: usize = 512;
pub const MAX_ARGUMENTS: usize = 128;
pub const MAX_ARGUMENT_BYTES: usize = 4096;
pub const MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_ARTIFACT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkerKind {
    Python,
    Bun,
    LanguageServer,
    Debugger,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerLimits {
    pub wall_clock_ms: u64,
    pub output_bytes: u64,
    pub artifact_bytes: u64,
    pub process_count: u16,
    #[serde(default)]
    pub network: bool,
}

impl Default for WorkerLimits {
    fn default() -> Self {
        Self {
            wall_clock_ms: 120_000,
            output_bytes: MAX_OUTPUT_BYTES,
            artifact_bytes: MAX_ARTIFACT_BYTES,
            process_count: 1,
            network: false,
        }
    }
}

impl WorkerLimits {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=86_400_000).contains(&self.wall_clock_ms),
            "invalid worker wall-clock limit"
        );
        ensure!(
            (1..=MAX_OUTPUT_BYTES).contains(&self.output_bytes),
            "invalid worker output limit"
        );
        ensure!(
            (1..=MAX_ARTIFACT_BYTES).contains(&self.artifact_bytes),
            "invalid worker artifact limit"
        );
        ensure!(
            (1..=64).contains(&self.process_count),
            "invalid worker process limit"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRequest {
    pub id: String,
    pub workspace_id: String,
    pub kind: WorkerKind,
    /// An executable path, never a shell command string.
    pub command: String,
    pub args: Vec<String>,
    pub environment_keys: Vec<String>,
    pub limits: WorkerLimits,
}

impl WorkerRequest {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.trim().is_empty() && self.id.len() <= 128,
            "invalid worker request ID"
        );
        ensure!(
            !self.workspace_id.trim().is_empty() && self.workspace_id.len() <= 256,
            "invalid worker workspace"
        );
        ensure!(
            !self.command.is_empty() && self.command.len() <= MAX_COMMAND_BYTES,
            "invalid worker command"
        );
        ensure!(
            self.command
                .bytes()
                .all(|byte| !byte.is_ascii_control() && byte != b' '),
            "worker command must be an executable path"
        );
        ensure!(
            self.args.len() <= MAX_ARGUMENTS,
            "worker argument limit exceeded"
        );
        ensure!(
            self.args.iter().all(|arg| arg.len() <= MAX_ARGUMENT_BYTES
                && arg.bytes().all(|byte| !byte.is_ascii_control())),
            "invalid worker argument"
        );
        ensure!(
            self.environment_keys.len() <= 64,
            "worker environment limit exceeded"
        );
        ensure!(
            self.environment_keys.iter().all(|key| !key.is_empty()
                && key.len() <= 128
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')),
            "invalid worker environment key"
        );
        self.limits.validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerArtifact {
    pub name: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub sha256: String,
}

impl WorkerArtifact {
    pub fn validate(&self, limit: u64) -> Result<()> {
        ensure!(
            !self.name.is_empty() && self.name.len() <= 256 && !self.name.contains('\0'),
            "invalid worker artifact name"
        );
        ensure!(
            !self.media_type.is_empty() && self.media_type.len() <= 128,
            "invalid worker artifact media type"
        );
        ensure!(
            self.size_bytes <= limit,
            "worker artifact exceeds its budget"
        );
        ensure!(
            self.sha256.len() == 64 && self.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid worker artifact digest"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerResult {
    pub request_id: String,
    pub status: String,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub artifacts: Vec<WorkerArtifact>,
}

impl WorkerResult {
    pub fn validate(&self, limits: &WorkerLimits) -> Result<()> {
        ensure!(
            !self.request_id.trim().is_empty(),
            "worker result request ID is required"
        );
        ensure!(
            matches!(
                self.status.as_str(),
                "completed" | "failed" | "canceled" | "timed_out"
            ),
            "invalid worker result status"
        );
        ensure!(
            self.stdout.len() as u64 <= limits.output_bytes,
            "worker stdout exceeds its budget"
        );
        ensure!(
            self.stderr.len() as u64 <= limits.output_bytes,
            "worker stderr exceeds its budget"
        );
        ensure!(
            self.artifacts.len() <= 256,
            "worker artifact count exceeded"
        );
        for artifact in &self.artifacts {
            artifact.validate(limits.artifact_bytes)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> WorkerRequest {
        WorkerRequest {
            id: "worker_1".into(),
            workspace_id: "workspace_1".into(),
            kind: WorkerKind::Python,
            command: "/usr/bin/python3".into(),
            args: vec!["script.py".into()],
            environment_keys: vec!["PYTHONPATH".into()],
            limits: WorkerLimits::default(),
        }
    }

    #[test]
    fn worker_contract_rejects_shell_commands_and_unbounded_output() {
        let mut invalid = request();
        invalid.command = "python3 -c".into();
        assert!(invalid.validate().is_err());
        let mut result = WorkerResult {
            request_id: "worker_1".into(),
            status: "completed".into(),
            exit_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            artifacts: Vec::new(),
        };
        result.stdout = "x".repeat((MAX_OUTPUT_BYTES + 1) as usize);
        assert!(result.validate(&WorkerLimits::default()).is_err());
    }

    #[test]
    fn worker_contract_accepts_typed_artifact_within_budget() {
        let request = request();
        request.validate().unwrap();
        let result = WorkerResult {
            request_id: request.id,
            status: "completed".into(),
            exit_code: Some(0),
            stdout: "ok".into(),
            stderr: String::new(),
            artifacts: vec![WorkerArtifact {
                name: "report.json".into(),
                media_type: "application/json".into(),
                size_bytes: 12,
                sha256: "a".repeat(64),
            }],
        };
        result.validate(&request.limits).unwrap();
    }
}
