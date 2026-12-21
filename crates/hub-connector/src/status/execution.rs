//! Change execution access without re-enrolling or deleting the worker.
use super::{MAX_BYTES, transport};
use crate::{Record, Registration, RegistrationGuard, Snapshot};
use anyhow::{Result, ensure};
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use serde_json::json;
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

const DENIED: &str = "Hub permission change is no longer authorized.";
const CHANGED: &str = "Saved Hub registration changed.";
const UNCERTAIN: &str =
    "Could not confirm Hub permission change; check the saved registration and Hub.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    id: Uuid,
    name: String,
    workspaces: Vec<String>,
    grant_revision: i64,
}

impl Receipt {
    fn matches(&self, worker: &Registration) -> bool {
        let workspaces: std::collections::BTreeSet<_> = self.workspaces.iter().collect();
        self.id == worker.id
            && self.name == worker.name
            && self.grant_revision == worker.grant_revision
            && workspaces.len() == self.workspaces.len()
            && workspaces.into_iter().eq(&worker.workspaces)
    }
}

async fn receipt(response: reqwest::Result<Response>) -> Result<Receipt> {
    let mut response = response.map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
    ensure!(response.status() == StatusCode::OK, "{UNCERTAIN}");
    ensure!(
        response
            .content_length()
            .is_none_or(|len| len <= MAX_BYTES as u64),
        "{UNCERTAIN}"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?
    {
        ensure!(bytes.len() + chunk.len() <= MAX_BYTES, "{UNCERTAIN}");
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))
}

async fn inspect(client: &Client, worker: &Registration) -> Result<Receipt> {
    receipt(
        client
            .get(format!("{}/v1/workers/{}", worker.origin, worker.id))
            .bearer_auth(&worker.token)
            .send()
            .await,
    )
    .await
}

type Allowed = Arc<dyn Fn() -> bool + Send + Sync>;

async fn recheck(
    guard: Arc<RegistrationGuard>,
    selected: Arc<Snapshot>,
    allowed: Allowed,
) -> Result<()> {
    tokio::task::spawn_blocking(move || check(&guard, &selected, &allowed))
        .await
        .map_err(|_| anyhow::anyhow!("{CHANGED}"))?
}

fn check(guard: &RegistrationGuard, selected: &Snapshot, allowed: &Allowed) -> Result<()> {
    ensure!(
        matches!(guard.snapshot(), Ok(Some(current)) if &current == selected),
        "{CHANGED}"
    );
    // Workspace authorization may inspect local storage. Always run it on the blocking pool.
    ensure!(allowed(), "{DENIED}");
    Ok(())
}

async fn save(
    guard: Arc<RegistrationGuard>,
    selected: Arc<Snapshot>,
    replacement: Registration,
    allowed: Allowed,
) -> Result<Arc<Snapshot>> {
    tokio::task::spawn_blocking(move || {
        check(&guard, &selected, &allowed)?;
        let Record::Registered(before) = &selected.record else {
            anyhow::bail!("{CHANGED}");
        };
        ensure!(allowed(), "{DENIED}");
        guard.update_grant(before, &replacement).map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
        let snapshot = guard.snapshot().map_err(|_| anyhow::anyhow!("{CHANGED}"))?
            .filter(|saved| matches!(&saved.record, Record::Registered(worker) if worker == &replacement))
            .ok_or_else(|| anyhow::anyhow!("{CHANGED}"))?;
        ensure!(allowed(), "{DENIED}");
        Ok(Arc::new(snapshot))
    }).await.map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?
}

/// Revoke the saved worker's execution grant using only its own credential.
/// A fresh request may reconcile a pending revocation, but never sends a second PUT.
pub async fn revoke_execution(
    guard: RegistrationGuard,
    selected: Snapshot,
    allowed: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<Registration> {
    update(guard, selected, BTreeSet::new(), None, Arc::new(allowed)).await
}

/// Grant an exact first allowlist. A pending grant can only be reconciled
/// by an authoritative read of that same allowlist and the next revision.
pub async fn grant_execution(
    guard: RegistrationGuard,
    selected: Snapshot,
    workspaces: BTreeSet<String>,
    enrollment_token: String,
    allowed: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<Registration> {
    ensure!(
        (1..=16).contains(&workspaces.len()) && workspaces.iter().all(|id| crate::setting_id(id)),
        "Provide 1 to 16 valid registered workspace IDs."
    );
    ensure!(
        enrollment_token.len() == 64
            && enrollment_token
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "Invalid Hub enrollment grant."
    );
    update(
        guard,
        selected,
        workspaces,
        Some(enrollment_token),
        Arc::new(allowed),
    )
    .await
}

async fn update(
    guard: RegistrationGuard,
    selected: Snapshot,
    desired: BTreeSet<String>,
    enrollment_token: Option<String>,
    allowed: Allowed,
) -> Result<Registration> {
    let guard = Arc::new(guard);
    let selected = Arc::new(selected);
    let Record::Registered(current) = &selected.record else {
        anyhow::bail!("{CHANGED}");
    };
    if let Some(token) = &enrollment_token {
        ensure!(
            current.workspaces.is_empty(),
            "An execution grant is already configured."
        );
        ensure!(token != &current.token, "Invalid Hub enrollment grant.");
    }
    crate::validate_grant(&current.name, &desired).map_err(|_| anyhow::anyhow!("{CHANGED}"))?;
    let changed = desired != current.workspaces;
    ensure!(
        current
            .pending_workspaces
            .as_ref()
            .is_none_or(|target| changed && target == &desired),
        "{UNCERTAIN}"
    );
    let mut next = current.clone();
    next.pending_workspaces = None;
    if changed {
        next.workspaces.clone_from(&desired);
        next.grant_revision = current
            .grant_revision
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("{UNCERTAIN}"))?;
    }
    let client = transport().map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
    recheck(guard.clone(), selected.clone(), allowed.clone()).await?;
    let remote = inspect(&client, current).await?;
    if current.pending_workspaces.is_some() {
        ensure!(remote.matches(&next), "{UNCERTAIN}");
        save(guard, selected, next.clone(), allowed).await?;
        return Ok(next);
    }
    ensure!(remote.matches(current), "{UNCERTAIN}");
    if !changed {
        recheck(guard, selected, allowed).await?;
        return Ok(next);
    }
    let initial_grant = enrollment_token.is_some();
    let mut pending = current.clone();
    let mut input = json!({"expectedRevision":current.grant_revision, "workspaces":desired});
    if let Some(token) = enrollment_token {
        input["enrollmentToken"] = json!(token);
    }
    pending.pending_workspaces = Some(desired);
    let staged = save(guard.clone(), selected.clone(), pending, allowed.clone()).await?;
    recheck(guard.clone(), staged.clone(), allowed.clone()).await?;
    let response = client
        .put(format!(
            "{}/v1/workers/{}/permissions",
            current.origin, current.id
        ))
        .bearer_auth(&current.token)
        .json(&input)
        .send()
        .await;
    if initial_grant
        && response.as_ref().is_ok_and(|reply| {
            matches!(
                reply.status(),
                StatusCode::BAD_REQUEST
                    | StatusCode::UNAUTHORIZED
                    | StatusCode::FORBIDDEN
                    | StatusCode::CONFLICT
                    | StatusCode::PAYLOAD_TOO_LARGE
            )
        })
    {
        save(guard, staged, current.clone(), allowed).await?;
        anyhow::bail!("Hub rejected the worker permission grant.");
    }
    let result = receipt(response).await?;
    ensure!(result.matches(&next), "{UNCERTAIN}");
    save(guard, staged, next.clone(), allowed).await?;
    Ok(next)
}

#[cfg(test)]
mod tests;
