use super::{
    Rows, credentials,
    error::CommandError,
    http::{Hub, InvalidResponse, NetworkFailure, origin},
    reporter::Reporter,
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, SystemTime},
};
use tokio::time::{Instant, sleep, timeout_at};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    device_code: String,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: String,
    expires_at: String,
    interval: u64,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Poll {
    Pending { interval: u64 },
    SlowDown { interval: u64 },
    RetryLater,
    Authorized { credential: String },
    Denied,
    Expired,
    Disclosed,
}

async fn post<T: DeserializeOwned>(
    client: &Client,
    url: &str,
    body: Value,
    status: StatusCode,
) -> Result<T> {
    let mut response = client
        .post(url)
        .json(&body)
        .send()
        .await
        .map_err(|_| NetworkFailure)?;
    ensure!(
        response.status() == status,
        "Hub login returned HTTP {}",
        response.status().as_u16()
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| NetworkFailure)? {
        ensure!(
            bytes.len() + chunk.len() <= 16 * 1024,
            "oversized Hub login response"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&bytes)
        .map_err(|_| InvalidResponse("Hub returned a malformed login response."))?)
}

fn check_start(target: &str, start: &Start) -> Result<Instant> {
    let code = &start.user_code;
    let url = format!("{target}/cli-login");
    ensure!(
        (32..=200).contains(&start.device_code.len())
            && (1..=40).contains(&code.len())
            && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && start.verification_uri == url
            && start.verification_uri_complete == format!("{url}?code={code}"),
        "Hub did not return an approval link for the selected origin"
    );
    let expires = DateTime::parse_from_rfc3339(&start.expires_at)
        .context("invalid Hub login expiration")?
        .with_timezone(&Utc);
    let now: DateTime<Utc> = SystemTime::now().into();
    let lifetime = (expires - now).to_std().context("Hub CLI login expired")?;
    Ok(Instant::now() + lifetime.min(Duration::from_secs(600)))
}

pub(super) async fn authorize(
    home: &Path,
    selected: Option<String>,
    reporter: Reporter,
) -> Result<Rows> {
    ensure!(
        cfg!(unix),
        "saved Hub login is not available on this platform; use an explicit key"
    );
    let target = match selected.or_else(|| std::env::var("PILSNER_HUB_URL").ok()) {
        Some(address) => origin(&address)?,
        None => {
            credentials::lookup(home, None)?
                .ok_or_else(|| {
                    CommandError::new("HUB_ORIGIN_REQUIRED", "specify the self-hosted Hub origin")
                })?
                .0
        }
    };
    reporter.progress(format_args!("Starting Hub login"));
    let client = Hub::transport()?;
    let base = format!("{target}/api/v1/cli-authorizations");
    let start: Start = post(&client, &base, json!({}), StatusCode::CREATED).await?;
    let end = check_start(&target, &start)?;
    let mut interval = start.interval;
    eprintln!(
        "Open {} to approve CLI login (code: {})",
        start.verification_uri_complete, start.user_code
    );
    let credential = timeout_at(end, async {
        loop {
            ensure!(
                (1..=600).contains(&interval),
                "invalid Hub login polling interval"
            );
            sleep(Duration::from_secs(interval)).await;
            let status: Poll = post(
                &client,
                &format!("{base}/poll"),
                json!({"deviceCode":start.device_code}),
                StatusCode::OK,
            )
            .await?;
            match status {
                Poll::Pending { interval: next } | Poll::SlowDown { interval: next } => {
                    interval = next
                }
                Poll::RetryLater => continue,
                Poll::Authorized { credential } => break Ok(credential),
                Poll::Denied => bail!("Hub CLI login was denied"),
                Poll::Expired => bail!("Hub CLI login expired"),
                Poll::Disclosed => bail!("Hub CLI login was already completed"),
            }
        }
    })
    .await
    .context("Hub CLI login expired")??;
    ensure!(
        (32..=1024).contains(&credential.len()),
        "invalid Hub credential"
    );
    credentials::save(home, &target, &credential)?;
    reporter.progress(format_args!("Logged in to Hub"));
    Ok(Rows {
        data: json!({"origin":target,"status":"logged_in"}),
        id: "origin",
        columns: &[("HUB", "origin"), ("STATUS", "status")],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_approval_instruction_for_another_origin_or_an_expired_link() {
        let mut start = Start {
            device_code: "x".repeat(64),
            user_code: "TEST-CODE".into(),
            verification_uri: "https://one.test/cli-login".into(),
            verification_uri_complete: "https://two.test/cli-login?code=TEST-CODE".into(),
            expires_at: "2099-01-01T00:00:00Z".into(),
            interval: 5,
        };
        assert!(check_start("https://one.test", &start).is_err());
        start.verification_uri_complete = "https://one.test/cli-login?code=TEST-CODE".into();
        assert!(check_start("https://one.test", &start).is_ok());
        start.expires_at = "2000-01-01T00:00:00Z".into();
        assert!(check_start("https://one.test", &start).is_err());
    }
}
