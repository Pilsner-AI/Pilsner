use crate::Forge;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Open,
    Closed,
    Merged,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Mergeable {
    Mergeable,
    Conflicting,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pending,
    Success,
    Failure,
    Cancelled,
    Skipped,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChecksStatus {
    None,
    Pending,
    Success,
    Failure,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub name: String,
    pub status: CheckStatus,
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequest {
    pub forge: Forge,
    pub project_path: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: State,
    pub body: Option<String>,
    pub base_ref_name: String,
    pub head_ref_name: String,
    pub head_sha: Option<String>,
    pub is_merged: bool,
    pub is_draft: bool,
    pub mergeable: Mergeable,
    pub review_decision: Option<ReviewDecision>,
    pub checks: Vec<Check>,
    pub checks_status: ChecksStatus,
    pub labels: Vec<String>,
    pub updated_at: Option<String>,
    /// Optional subresources may not be readable by every installed client.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<&'static str>,
}

impl ChangeRequest {
    pub(crate) fn finish(&mut self) {
        self.checks_status = if self.checks.is_empty() {
            ChecksStatus::None
        } else if self.checks.iter().any(|c| c.status == CheckStatus::Failure) {
            ChecksStatus::Failure
        } else if self
            .checks
            .iter()
            .any(|c| matches!(c.status, CheckStatus::Pending | CheckStatus::Unknown))
        {
            ChecksStatus::Pending
        } else {
            ChecksStatus::Success
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthState {
    Authenticated,
    Unauthenticated,
    CliMissing,
    Error,
}

#[derive(Clone, Default)]
pub struct MetadataEdit {
    pub title: Option<String>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SafeAction {
    Close,
    Reopen,
}
