//! Forward a leased experiment job to the private loopback host adapter.
use super::*;
use pilsner_domain::experiment::HubExperimentSchedule;

pub(super) async fn dispatch(
    worker: &Connector,
    job: &Job,
    target: &HubExperimentSchedule,
) -> Result<()> {
    if worker.registration.is_none()
        || target.worker != worker.worker
        || !target.valid()
        || !worker.experiment_schedules.contains(&target.schedule_id)
        || !worker.workspaces.contains(&job.workspace)
    {
        return worker
            .report(
                job,
                "interrupted",
                None,
                false,
                Some(json!({"reason":"Experiment schedule is not enabled locally"})),
            )
            .await;
    }
    worker.check_registration().await?;
    let receipt = submit(worker, job, target).await?;
    match receipt {
        Some(receipt) => {
            worker
                .report(job, "succeeded", None, false, Some(receipt))
                .await
        }
        None => {
            worker
                .report(
                    job,
                    "interrupted",
                    None,
                    false,
                    Some(json!({"reason":"Host refused the experiment schedule"})),
                )
                .await
        }
    }
}

#[cfg(unix)]
async fn submit(
    worker: &Connector,
    job: &Job,
    target: &HubExperimentSchedule,
) -> Result<Option<Value>> {
    use pilsner_domain::experiment::HubExperimentDispatch;
    use std::net::SocketAddr;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Endpoint {
        listen: SocketAddr,
        server_id: String,
    }
    let runtime = worker.options.pilsner_home.join("runtime");
    let (endpoint, credential) = tokio::task::spawn_blocking(move || -> Result<_> {
        let dir = pilsner_hub_connector::private::directory(&runtime, false)?
            .context("Local host is unavailable")?;
        let endpoint = serde_json::from_slice::<Endpoint>(
            &pilsner_hub_connector::private::read(&dir, "endpoint.json")?
                .context("Local host is unavailable")?,
        )?;
        let credential = String::from_utf8(
            pilsner_hub_connector::private::read(&dir, "local-credential")?
                .context("Local host is unavailable")?,
        )?;
        ensure!(
            credential.len() == 64 && credential.bytes().all(|b| b.is_ascii_hexdigit()),
            "Local host is unavailable"
        );
        Ok((endpoint, credential))
    })
    .await??;
    if endpoint.server_id != target.target_host_id || !endpoint.listen.ip().is_loopback() {
        return Ok(None);
    }
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()?;
    let reply = client
        .post(format!(
            "http://{}/api/hub/experiment-dispatch",
            endpoint.listen
        ))
        .bearer_auth(credential)
        .json(&HubExperimentDispatch {
            run_id: job.run_id,
            lease_token: job.lease_token.clone(),
            workspace: job.workspace.clone(),
            target: target.clone(),
        })
        .send()
        .await?;
    use reqwest::StatusCode;
    if matches!(reply.status(), StatusCode::FORBIDDEN | StatusCode::CONFLICT) {
        return Ok(None);
    }
    let mut reply = reply.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = reply.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= 1024,
            "Invalid experiment schedule receipt"
        );
        bytes.extend_from_slice(&chunk);
    }
    let receipt: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        receipt.as_object().is_some_and(|fields| fields.len() == 1)
            && receipt["experimentRunId"].as_str().is_some_and(|id| id
                .strip_prefix("exprun_schedule_")
                .is_some_and(
                    |hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                )),
        "Invalid experiment schedule receipt"
    );
    Ok(Some(receipt))
}

#[cfg(not(unix))]
async fn submit(_: &Connector, _: &Job, _: &HubExperimentSchedule) -> Result<Option<Value>> {
    Ok(None)
}
