//! Redeem a one-use grant for a presence-only worker.
use super::{MAX_BYTES, transport};
use crate::{Pending, Record, Registration, RegistrationGuard, Snapshot};
use anyhow::{Result, ensure};
use reqwest::{Response, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const DENIED: &str = "Hub enrollment is no longer authorized.";
const CHANGED: &str = "Saved Hub registration changed.";
const UNCERTAIN: &str =
    "Hub enrollment may have succeeded; check Hub before replacing the saved reservation.";
const REJECTED: &str = "Hub rejected the enrollment grant.";

type Allowed = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Issued {
    id: Uuid,
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Verification {
    id: Uuid,
    name: String,
    workspaces: Vec<String>,
    grant_revision: i64,
}

fn exact_secret(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn reservation(guard: &RegistrationGuard, selected: &Snapshot, allowed: &Allowed) -> Result<()> {
    ensure!(allowed(), "{DENIED}");
    ensure!(
        matches!(guard.snapshot(), Ok(Some(current)) if &current == selected),
        "{CHANGED}"
    );
    Ok(())
}

async fn blocking<T: Send + 'static>(op: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(op)
        .await
        .map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?
}

async fn body<T: DeserializeOwned>(mut response: Response) -> Result<T> {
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

/// Enroll a new worker with no execution grant. The caller must establish that
/// the supplied origin and one-use grant came from the local owner's review.
pub async fn enroll_presence(
    guard: RegistrationGuard,
    origin: String,
    token: String,
    allowed: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<Registration> {
    ensure!(allowed(), "{DENIED}");
    ensure!(
        exact_secret(&token) && crate::origin(&origin).is_ok_and(|value| value == origin),
        "Invalid Hub origin or enrollment grant."
    );
    let client = transport().map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
    let guard = Arc::new(guard);
    let allowed: Allowed = Arc::new(allowed);
    let draft = Pending {
        version: 1,
        name: format!("daemon-{}", Uuid::new_v4().simple()),
        origin,
        workspaces: Default::default(),
    };
    let selected = {
        let guard = guard.clone();
        let allowed = allowed.clone();
        blocking(move || {
            ensure!(allowed(), "{DENIED}");
            ensure!(matches!(guard.snapshot(), Ok(None)), "{CHANGED}");
            guard.reserve(&draft).map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
            let current = guard.snapshot().map_err(|_| anyhow::anyhow!("{CHANGED}"))?
                .filter(|snapshot| matches!(&snapshot.record, Record::Pending(saved) if saved == &draft))
                .ok_or_else(|| anyhow::anyhow!("{CHANGED}"))?;
            Ok(Arc::new(current))
        }).await?
    };
    let Record::Pending(draft) = &selected.record else {
        anyhow::bail!("{CHANGED}");
    };
    let recheck = || {
        let guard = guard.clone();
        let selected = selected.clone();
        let allowed = allowed.clone();
        blocking(move || reservation(&guard, &selected, &allowed))
    };
    recheck().await?;
    ensure!(allowed(), "{DENIED}");
    let response = client
        .post(format!("{}/v1/workers/enroll", draft.origin))
        .bearer_auth(&token)
        .json(&json!({"name":draft.name,"workspaces":[]}))
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
    if matches!(
        response.status(),
        StatusCode::BAD_REQUEST
            | StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::CONFLICT
            | StatusCode::PAYLOAD_TOO_LARGE
    ) {
        // Match the CLI's definite rejection classification and remove only
        // the same private reservation made for this exchange.
        blocking(move || {
            reservation(&guard, &selected, &allowed)?;
            guard
                .remove_snapshot(&selected)
                .map_err(|_| anyhow::anyhow!("{CHANGED}"))
        })
        .await?;
        anyhow::bail!("{REJECTED}");
    }
    ensure!(response.status() == StatusCode::CREATED, "{UNCERTAIN}");
    let issued: Issued = body(response).await?;
    ensure!(
        exact_secret(&issued.token) && issued.token != token,
        "{UNCERTAIN}"
    );
    drop(token);
    let worker = Registration {
        version: 1,
        id: issued.id,
        token: issued.token,
        name: draft.name.clone(),
        origin: draft.origin.clone(),
        workspaces: Default::default(),
        grant_revision: 0,
        pending_workspaces: None,
    };
    worker
        .validate()
        .map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
    recheck().await?;
    ensure!(allowed(), "{DENIED}");
    let response = client
        .get(format!("{}/v1/workers/{}", worker.origin, worker.id))
        .bearer_auth(&worker.token)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
    ensure!(response.status() == StatusCode::OK, "{UNCERTAIN}");
    let confirmed: Verification = body(response).await?;
    ensure!(
        confirmed.id == worker.id
            && confirmed.name == worker.name
            && confirmed.workspaces.is_empty()
            && confirmed.grant_revision == 0,
        "{UNCERTAIN}"
    );
    blocking(move || {
        reservation(&guard, &selected, &allowed)?;
        ensure!(allowed(), "{DENIED}");
        guard
            .save(&worker)
            .map_err(|_| anyhow::anyhow!("{UNCERTAIN}"))?;
        ensure!(allowed(), "{DENIED}");
        Ok(worker)
    })
    .await
}

#[cfg(test)]
mod tests;
