//! Typed Hub Swarm owner pickup. No generic agent job is accepted here.
use super::{Registration, StatusCode, transport};
use anyhow::{Context, Result, ensure};
use pilsner_domain::swarm::{HubSwarmBinding, HubSwarmSchedule};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use uuid::Uuid;

const DENIED: &str = "Hub Swarm request not confirmed";

#[derive(Clone, Serialize, PartialEq, Eq)]
pub struct Review {
    pub trigger: String,
    pub revision: i64,
    pub workspace: String,
    pub target: HubSwarmSchedule,
}

impl Review {
    pub fn validate(&self, worker: &Registration) -> Result<()> {
        worker.validate()?;
        ensure!(
            worker.pending_workspaces.is_none()
                && self.target.valid()
                && self.target.worker == worker.id
                && worker.workspaces.contains(&self.workspace)
                && self.revision > 0
                && self.trigger.len() <= 64
                && self
                    .trigger
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_lowercase)
                && self
                    .trigger
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b)),
            DENIED
        );
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    job: Option<Lease>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub run_id: Uuid,
    lease_token: String,
    workspace: String,
    trigger: String,
    revision: i64,
    swarm_schedule: HubSwarmSchedule,
}

impl Lease {
    fn check(&self, scope: &Review) -> Result<()> {
        ensure!(
            !self.run_id.is_nil()
                && self.lease_token.len() == 64
                && self.lease_token.bytes().all(|b| b.is_ascii_hexdigit())
                && self.trigger == scope.trigger
                && self.revision == scope.revision
                && self.workspace == scope.workspace
                && self.swarm_schedule == scope.target,
            DENIED
        );
        Ok(())
    }
}

async fn decode<T: DeserializeOwned>(mut response: reqwest::Response) -> Result<T> {
    ensure!(response.status() == StatusCode::OK, DENIED);
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(body.len() + chunk.len() <= 8192, DENIED);
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok().context(DENIED)
}

pub async fn verify_trigger(worker: &Registration, scope: &Review) -> Result<()> {
    scope.validate(worker)?;
    let reply = transport()?
        .post(format!(
            "{}/v1/workers/{}/review-swarm-schedule",
            worker.origin, worker.id
        ))
        .bearer_auth(&worker.token)
        .json(scope)
        .send()
        .await?;
    ensure!(reply.status() == StatusCode::NO_CONTENT, DENIED);
    Ok(())
}

pub async fn claim(worker: &Registration, scope: &Review) -> Result<Option<Lease>> {
    scope.validate(worker)?;
    let response = transport()?
        .post(format!(
            "{}/v1/workers/{}/claim-swarm-schedule",
            worker.origin, worker.id
        ))
        .bearer_auth(&worker.token)
        .json(scope)
        .send()
        .await?;
    let envelope: Envelope = decode(response).await?;
    if let Some(job) = &envelope.job {
        job.check(scope)?;
    }
    Ok(envelope.job)
}

pub async fn binding(
    worker: &Registration,
    scope: &Review,
    job: &Lease,
) -> Result<HubSwarmBinding> {
    scope.validate(worker)?;
    job.check(scope)?;
    let response = transport()?
        .post(format!(
            "{}/v1/workers/{}/runs/{}/swarm-schedule-binding",
            worker.origin, worker.id, job.run_id
        ))
        .bearer_auth(&worker.token)
        .json(&json!({"lease_token":job.lease_token}))
        .send()
        .await?;
    let proof: HubSwarmBinding = decode(response).await?;
    ensure!(
        proof.run_id == job.run_id
            && proof.trigger == scope.trigger
            && proof.revision == scope.revision
            && proof.workspace == scope.workspace
            && proof.target == scope.target
            && proof.expires_ms > 0,
        DENIED
    );
    Ok(proof)
}

fn outcome(receipt: Option<&str>) -> Result<(&'static str, serde_json::Value)> {
    Ok(match receipt {
        Some(id) => {
            ensure!(
                id.strip_prefix("swarmrun_").is_some_and(|s| s.len() == 32
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
                DENIED
            );
            ("succeeded", json!({"swarmRunId": id}))
        }
        None => (
            "interrupted",
            json!({"reason":"Host refused the Swarm schedule"}),
        ),
    })
}

/// This response can acknowledge an earlier report or grant report-only
/// authority. Never return the replacement lease to an execution caller.
pub async fn recover(
    worker: &Registration,
    scope: &Review,
    run: Uuid,
    receipt: Option<&str>,
) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Recovery {
        reported: bool,
        job: Option<Lease>,
    }
    scope.validate(worker)?;
    ensure!(!run.is_nil(), DENIED);
    let mut input = serde_json::to_value(scope)?;
    input["output"] = outcome(receipt)?.1;
    let response = transport()?
        .post(format!(
            "{}/v1/workers/{}/runs/{run}/recover-swarm-schedule",
            worker.origin, worker.id
        ))
        .bearer_auth(&worker.token)
        .json(&input)
        .send()
        .await?;
    let answer: Recovery = decode(response).await?;
    match (answer.reported, answer.job) {
        (true, None) => Ok(()),
        (false, Some(job)) if job.run_id == run => report(worker, scope, &job, receipt).await,
        _ => anyhow::bail!(DENIED),
    }
}

pub async fn report(
    worker: &Registration,
    scope: &Review,
    job: &Lease,
    receipt: Option<&str>,
) -> Result<()> {
    scope.validate(worker)?;
    job.check(scope)?;
    let (status, output) = outcome(receipt)?;
    let response = transport()?
        .post(format!(
            "{}/v1/workers/{}/runs/{}",
            worker.origin, worker.id, job.run_id
        ))
        .bearer_auth(&worker.token)
        .json(&json!({"lease_token":job.lease_token,"status":status,
            "agent_id":null,"session_available":false,"output":output}))
        .send()
        .await?;
    ensure!(response.status().is_success(), DENIED);
    Ok(())
}
