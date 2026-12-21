//! Read and verify the registered worker's current Hub identity and grant.
use crate::Registration;
use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use std::{collections::BTreeSet, time::Duration};
use uuid::Uuid;

const MAX_BYTES: usize = 128 * 1024;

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

/// Query only the already approved origin, independently of ambient HTTP proxy settings.
pub async fn verify(worker: &Registration) -> Result<Inspection> {
    worker.validate()?;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| anyhow::anyhow!("Hub status unavailable"))?;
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
