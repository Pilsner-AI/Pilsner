use super::*;
use pilsner_domain::hub_outcome::{NoticeReport, OutcomeReport, PendingOutcome};

pub async fn pending(worker: &Registration, after: Option<Uuid>) -> Result<Vec<PendingOutcome>> {
    worker.validate()?;
    let client = transport()?;
    let mut url = format!(
        "{}/v1/workers/{}/scheduled-outcomes",
        worker.origin, worker.id
    );
    if let Some(after) = after {
        url.push_str(&format!("?after={after}"));
    }
    let mut response = client
        .get(url)
        .bearer_auth(&worker.token)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Hub outcome lookup unavailable"))?;
    // A mixed-version Hub need not implement outcome collection.
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    ensure!(
        response.status() == StatusCode::OK,
        "Hub outcome lookup unavailable"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Hub outcome response unavailable"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= 32_768,
            "Hub outcome response too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    let jobs: Vec<PendingOutcome> = serde_json::from_slice(&bytes)
        .ok()
        .context("Invalid Hub outcome bindings")?;
    ensure!(
        jobs.len() <= 24
            && jobs
                .iter()
                .all(|job| !job.run_id.is_nil() && job.kind.valid_local_run(&job.local_run_id)),
        "Invalid Hub outcome bindings"
    );
    Ok(jobs)
}

pub async fn report(worker: &Registration, run: Uuid, report: &OutcomeReport) -> Result<()> {
    worker.validate()?;
    let response = transport()?
        .post(format!(
            "{}/v1/workers/{}/runs/{run}/outcome",
            worker.origin, worker.id
        ))
        .bearer_auth(&worker.token)
        .json(report)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Hub outcome report unavailable"))?;
    ensure!(
        response.status() == StatusCode::NO_CONTENT,
        "Hub outcome report refused"
    );
    Ok(())
}

pub async fn notice(worker: &Registration, run: Uuid, report: &NoticeReport) -> Result<()> {
    worker.validate()?;
    let response = transport()?
        .post(format!(
            "{}/v1/workers/{}/runs/{run}/notice",
            worker.origin, worker.id
        ))
        .bearer_auth(&worker.token)
        .json(report)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Hub workflow notice unavailable"))?;
    ensure!(
        response.status() == StatusCode::NO_CONTENT,
        "Hub workflow notice refused"
    );
    Ok(())
}
