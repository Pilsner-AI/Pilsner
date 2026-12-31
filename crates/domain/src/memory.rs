//! Workspace-scoped memory records. Shared memory requires an explicit promotion.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryScope {
    Workspace,
    Session,
    Agent,
    Provider,
    Shared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCitation {
    pub source_session_id: Option<String>,
    pub source_artifact_id: Option<String>,
    pub locator: String,
}

impl MemoryCitation {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.source_session_id.is_some() || self.source_artifact_id.is_some(),
            "memory citation needs a source"
        );
        anyhow::ensure!(
            !self.locator.trim().is_empty() && self.locator.len() <= 512,
            "invalid memory citation locator"
        );
        validate_source_ids(&self.source_session_id, &self.source_artifact_id)?;
        Ok(())
    }
}

fn validate_source_ids(session: &Option<String>, artifact: &Option<String>) -> anyhow::Result<()> {
    anyhow::ensure!(
        session
            .iter()
            .chain(artifact)
            .all(|id| !id.is_empty() && id.len() <= 256),
        "invalid memory source ID"
    );
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryExportScope {
    Local,
    Shared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRetentionEntry {
    pub id: String,
    pub title: String,
    pub revision: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRetentionBatch {
    pub entries: Vec<MemoryRetentionEntry>,
    pub has_more: bool,
}

pub const MEMORY_EXPORT_MAX_RECORDS: usize = 500;
pub const MEMORY_EXPORT_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const MEMORY_RETENTION_MAX_RECORDS: usize = 50;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryRecord {
    pub id: String,
    pub workspace_id: String,
    pub scope: MemoryScope,
    pub scope_id: String,
    pub title: String,
    pub body: String,
    pub source_session_id: Option<String>,
    pub source_artifact_id: Option<String>,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub promoted_at: Option<String>,
    #[serde(default)]
    pub citations: Vec<MemoryCitation>,
}

impl MemoryRecord {
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.id.is_empty()
                && self.id.len() <= 256
                && !self.workspace_id.is_empty()
                && self.workspace_id.len() <= 256,
            "memory identity is required"
        );
        anyhow::ensure!(
            !self.scope_id.is_empty() && self.scope_id.len() <= 256,
            "memory scope is required"
        );
        anyhow::ensure!(
            !self.title.trim().is_empty() && self.title.len() <= 256,
            "invalid memory title"
        );
        anyhow::ensure!(
            !self.body.trim().is_empty() && self.body.len() <= 64 * 1024,
            "invalid memory body"
        );
        anyhow::ensure!(self.revision > 0, "memory revision is required");
        validate_source_ids(&self.source_session_id, &self.source_artifact_id)?;
        anyhow::ensure!(self.citations.len() <= 128, "too many memory citations");
        for citation in &self.citations {
            citation.validate()?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySearchHit {
    pub record: MemoryRecord,
    pub snippet: String,
    pub rank: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedMemoryHit {
    pub id: String,
    pub title: String,
    pub excerpt: String,
}

pub fn redact_secrets(input: &str) -> String {
    input
        .split_whitespace()
        .map(|word| {
            let lower = word.to_ascii_lowercase();
            if (lower.contains("token=")
                || lower.contains("password=")
                || lower.contains("secret=")
                || lower.contains("api_key=")
                || lower.starts_with("sk-")
                || lower.starts_with("ghp_"))
                && word.len() > 8
            {
                word.split_once('=')
                    .map(|(key, _)| format!("{key}=[REDACTED]"))
                    .unwrap_or_else(|| "[REDACTED]".into())
            } else {
                word.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn redacts_common_credentials() {
        assert_eq!(
            redact_secrets("token=abc12345 password=hunter2"),
            "token=[REDACTED] password=[REDACTED]"
        );
        assert_eq!(redact_secrets("normal note"), "normal note");
    }
}
