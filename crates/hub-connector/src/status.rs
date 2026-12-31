//! Contact the Hub for an existing worker registration.
use crate::Registration;
use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use std::{collections::BTreeSet, time::Duration};
use uuid::Uuid;

const MAX_BYTES: usize = 128 * 1024;

pub mod pickup;
pub mod swarm_schedule;
pub mod workflow_outcomes;

#[cfg(all(test, unix))]
fn fixture_home() -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    pub id: Uuid,
    pub name: String,
    pub workspaces: BTreeSet<String>,
    #[serde(default)]
    pub grant_revision: i64,
    pub last_seen_ms: Option<i64>,
}

impl Inspection {
    pub fn matches(&self, worker: &Registration) -> bool {
        self.id == worker.id
            && self.name == worker.name
            && self.grant_revision == worker.grant_revision
            && self.workspaces == worker.workspaces
    }
}

fn transport() -> reqwest::Result<Client> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()
}

/// Query only the already approved origin, independently of ambient HTTP proxy settings.
pub async fn verify(worker: &Registration) -> Result<Inspection> {
    worker.validate()?;
    let client = transport().map_err(|_| anyhow::anyhow!("Hub status unavailable"))?;
    let mut response = client
        .get(format!("{}/v1/workers/{}", worker.origin, worker.id))
        .bearer_auth(&worker.token)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Hub status unavailable"))?;
    ensure!(
        response.status() == StatusCode::OK,
        "Hub status unavailable"
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= MAX_BYTES as u64),
        "Hub status unavailable"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Hub status unavailable"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= MAX_BYTES,
            "Hub status unavailable"
        );
        bytes.extend_from_slice(&chunk);
    }
    let status: Inspection = serde_json::from_slice(&bytes)
        .ok()
        .context("Hub status unavailable")?;
    ensure!(
        status.matches(worker),
        "Hub worker identity or grant changed"
    );
    Ok(status)
}

#[derive(Deserialize, PartialEq)]
pub struct ExecutionBinding {
    pub run_id: String,
    pub workspace: String,
    pub agent: ExecutionSettings,
    pub prompt: String,
    pub expires_ms: i64,
}

#[derive(Deserialize, PartialEq)]
pub struct ExecutionSettings {
    pub provider: String,
    pub model: Option<String>,
    pub mode: Option<String>,
    #[serde(rename = "thinkingOptionId")]
    pub thinking: Option<String>,
    pub options: serde_json::Map<String, serde_json::Value>,
}

/// Ask the approved Hub to verify the specific lease; neither credential is a
/// general-purpose inbound login for the host.
pub async fn execution_binding(
    worker: &Registration,
    run: Uuid,
    lease_token: &str,
) -> Result<ExecutionBinding> {
    worker.validate()?;
    ensure!(
        worker.pending_workspaces.is_none() && lease_token.len() == 64,
        "Execution binding unavailable"
    );
    let mut reply = transport()
        .map_err(|_| anyhow::anyhow!("Execution binding unavailable"))?
        .post(format!(
            "{}/v1/workers/{}/runs/{run}/binding",
            worker.origin, worker.id
        ))
        .bearer_auth(&worker.token)
        .json(&serde_json::json!({"lease_token": lease_token}))
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Execution binding unavailable"))?;
    ensure!(
        reply.status() == StatusCode::OK,
        "Execution binding unavailable"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = reply
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Execution binding unavailable"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= 256 * 1024,
            "Execution binding unavailable"
        );
        bytes.extend_from_slice(&chunk);
    }
    let scope: ExecutionBinding = serde_json::from_slice(&bytes)
        .ok()
        .context("Execution binding unavailable")?;
    ensure!(
        scope.run_id == run.to_string() && worker.workspaces.contains(&scope.workspace),
        "Execution binding unavailable"
    );
    Ok(scope)
}

/// Resolve a typed experiment target from the approved Hub, never from a worker offer alone.
pub async fn experiment_binding(
    worker: &Registration,
    run: Uuid,
    lease_token: &str,
) -> Result<Option<pilsner_domain::experiment::HubExperimentBinding>> {
    const DENIED: &str = "Experiment binding unavailable";
    worker.validate()?;
    ensure!(
        worker.pending_workspaces.is_none() && lease_token.len() == 64,
        DENIED
    );
    let mut reply = transport()
        .map_err(|_| anyhow::anyhow!("{DENIED}"))?
        .post(format!(
            "{}/v1/workers/{}/runs/{run}/experiment-binding",
            worker.origin, worker.id
        ))
        .bearer_auth(&worker.token)
        .json(&serde_json::json!({"lease_token":lease_token}))
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("{DENIED}"))?;
    if matches!(
        reply.status(),
        StatusCode::NOT_FOUND
            | StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::CONFLICT
    ) {
        return Ok(None);
    }
    ensure!(reply.status() == StatusCode::OK, DENIED);
    let mut bytes = Vec::new();
    while let Some(chunk) = reply
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("{DENIED}"))?
    {
        ensure!(bytes.len() + chunk.len() <= 4096, DENIED);
        bytes.extend_from_slice(&chunk);
    }
    let scope: pilsner_domain::experiment::HubExperimentBinding =
        serde_json::from_slice(&bytes).ok().context(DENIED)?;
    ensure!(
        scope.run_id == run
            && scope.target.worker == worker.id
            && scope.target.valid()
            && worker.workspaces.contains(&scope.workspace),
        DENIED
    );
    Ok(Some(scope))
}

/// Only an explicit 204 acknowledges self-revocation. Do not retry ambiguous outcomes.
pub async fn revoke(worker: &Registration) -> Result<()> {
    const UNKNOWN: &str = "Hub did not confirm revocation; local registration retained";
    worker.validate()?;
    let response = transport()
        .map_err(|_| anyhow::anyhow!("{UNKNOWN}"))?
        .delete(format!("{}/v1/workers/{}", worker.origin, worker.id))
        .bearer_auth(&worker.token)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("{UNKNOWN}"))?;
    ensure!(response.status() == StatusCode::NO_CONTENT, "{UNKNOWN}");
    Ok(())
}

#[cfg(unix)]
mod execution;
#[cfg(unix)]
pub use execution::{grant_execution, revoke_execution};

#[cfg(unix)]
mod enrollment;
#[cfg(unix)]
pub use enrollment::enroll_presence;
