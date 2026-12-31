//! Experiment-only HTTP exchange for the host's reviewed Hub pickup.
use super::{Registration, StatusCode, transport};
use anyhow::{Context, Result, ensure};
use pilsner_domain::experiment::{HubExperimentDispatch, HubExperimentSchedule};
use pilsner_domain::swarm::HubMeasurement;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

#[derive(Deserialize)]
struct Envelope {
    job: Option<Claim>,
}

#[derive(Deserialize)]
struct Claim {
    run_id: Uuid,
    workspace: String,
    lease_token: String,
    experiment_schedule: HubExperimentSchedule,
}

pub async fn claim(worker: &Registration, schedule: &str) -> Result<Option<HubExperimentDispatch>> {
    worker.validate()?;
    ensure!(
        worker.pending_workspaces.is_none() && HubExperimentSchedule::valid_schedule_id(schedule),
        "Hub schedule not ready"
    );
    let reply = transport()?
        .post(format!(
            "{}/v1/workers/{}/claim-experiment",
            worker.origin, worker.id
        ))
        .bearer_auth(&worker.token)
        .header("x-pilsner-experiment-schedules", schedule)
        .send()
        .await?;
    decode(worker, schedule, reply).await
}

/// A grant can only be consumed on the registered origin by the chosen worker.
/// A lost response must not cause another claim.
pub async fn claim_swarm(
    worker: &Registration,
    pin: &HubMeasurement,
    target: &HubExperimentSchedule,
    attempt_id: &str,
) -> Result<HubExperimentDispatch> {
    worker.validate()?;
    ensure!(
        worker.pending_workspaces.is_none()
            && worker.id == pin.worker_id
            && worker.origin == pin.hub_origin
            && worker.workspaces.contains(&pin.workspace_id)
            && target.valid()
            && target.worker == worker.id
            && target.schedule_id == pin.schedule_id
            && !pin.run_id.is_nil()
            && attempt_id
                .strip_prefix("swarmattempt_")
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())),
        "Hub worker or measurement changed"
    );
    let offer = json!({"run_id":pin.run_id,"workspace":pin.workspace_id,"trigger":pin.trigger,
        "revision":pin.revision,"expires_ms":pin.expires_ms,"target":target});
    let reply = transport()?
        .post(format!(
            "{}/v1/workers/{}/runs/{}/claim-swarm",
            worker.origin, worker.id, pin.run_id
        ))
        .bearer_auth(&worker.token)
        .json(&json!({"offer":offer, "attempt_id":attempt_id}))
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Hub claim not confirmed"))?;
    let job = decode(worker, &pin.schedule_id, reply)
        .await?
        .context("No Hub offer")?;
    ensure!(
        job.run_id == pin.run_id && job.workspace == pin.workspace_id && &job.target == target,
        "Hub offer changed"
    );
    Ok(job)
}

async fn decode(
    worker: &Registration,
    schedule: &str,
    mut reply: reqwest::Response,
) -> Result<Option<HubExperimentDispatch>> {
    ensure!(reply.status() == StatusCode::OK, "Hub claim unavailable");
    let mut body = Vec::new();
    while let Some(chunk) = reply.chunk().await? {
        ensure!(body.len() + chunk.len() <= 16384, "Hub reply too large");
        body.extend_from_slice(&chunk);
    }
    let envelope: Envelope = serde_json::from_slice(&body)
        .ok()
        .context("Invalid Hub claim")?;
    let Some(job) = envelope.job else {
        return Ok(None);
    };
    let target = job.experiment_schedule;
    ensure!(
        !job.run_id.is_nil()
            && target.valid()
            && target.worker == worker.id
            && target.schedule_id == schedule
            && worker.workspaces.contains(&job.workspace)
            && job.lease_token.len() == 64
            && job.lease_token.bytes().all(|b| b.is_ascii_hexdigit()),
        "Hub target mismatch"
    );
    Ok(Some(HubExperimentDispatch {
        run_id: job.run_id,
        workspace: job.workspace,
        lease_token: job.lease_token,
        target,
    }))
}

pub async fn report(
    worker: &Registration,
    job: &HubExperimentDispatch,
    receipt: Option<&str>,
) -> Result<()> {
    worker.validate()?;
    ensure!(
        job.target.worker == worker.id && worker.workspaces.contains(&job.workspace),
        "Hub worker changed"
    );
    let (status, output) = match receipt {
        Some(id) => {
            ensure!(
                id.strip_prefix("exprun_schedule_")
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                "Invalid experiment receipt"
            );
            ("succeeded", json!({"experimentRunId":id}))
        }
        None => (
            "interrupted",
            json!({"reason":"Host refused the experiment schedule"}),
        ),
    };
    transport()?
        .post(format!(
            "{}/v1/workers/{}/runs/{}",
            worker.origin, worker.id, job.run_id
        ))
        .bearer_auth(&worker.token)
        .json(&json!({"lease_token":job.lease_token,"status":status,
            "agent_id":null,"session_available":false,"output":output}))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}
