//! The source pins routing and the expected receipt. Only the destination owns a Hub worker.
use super::*;
use crate::wire::swarm::hub_measurement::scheduled_id;
use pilsner_domain::swarm::HubMeasurement;

async fn check(auth: &Authority, body: &Value) -> Result<()> {
    let guard = auth.clone();
    let request = body.clone();
    auth.host
        .db
        .call(move |db| {
            let workspace = field(&request, "workspaceId", 128)?;
            let actor = guard.authorize(db, workspace, &request)?;
            let managed = request["type"] == "workspace.swarm.managed-hub-target.request";
            ensure!(
                actor.role.can_edit()
                    && if managed {
                        hub_owner(&guard)
                    } else {
                        is_owner(&guard)
                    },
                UNAVAILABLE
            );
            permits(
                &guard,
                field(&request, "hostId", 128)?,
                if managed {
                    Placement::DiscoverHubResearch
                } else {
                    Placement::Measurement
                },
            )
        })
        .await
}

pub(in crate::wire::swarm) async fn hub_catalog(auth: &Authority, body: &Value) -> Result<Value> {
    let managed = body["type"] == "workspace.swarm.managed-hub-target.request";
    ensure!(
        (if managed {
            hub_owner(auth)
        } else {
            is_owner(auth)
        }) && body.as_object().is_some_and(|o| o.len() == 6),
        UNAVAILABLE
    );
    let _slot = DISCOVERY
        .try_acquire()
        .context("Too many concurrent measurement reviews")?;
    let host = field(body, "hostId", 128)?;
    let experiment = field(body, "experimentId", 128)?;
    let pin: HubMeasurement =
        serde_json::from_value(body["hubMeasurement"].clone()).context(UNAVAILABLE)?;
    ensure!(
        link_id(host)
            && link_id(experiment)
            && link_id(&pin.workspace_id)
            && pin.expires_ms > Utc::now().timestamp_millis()
            && pilsner_hub_connector::origin(&pin.hub_origin)? == pin.hub_origin,
        UNAVAILABLE
    );
    check(auth, body).await?;
    let (mut link, registration) =
        timeout(CONNECT, connect(auth, host, None, false, true, managed))
            .await
            .ok()
            .and_then(Result::ok)
            .context(UNAVAILABLE)?;
    let mut request = json!({"action":"hubReview","workspaceId":pin.workspace_id,
        "experimentId":experiment,"hubMeasurement":pin});
    let operation = if managed {
        request["sourceHostId"] = json!(auth.host.server_id);
        Operation::managed_hub_research(request)?
    } else {
        Operation::paired_measurement(request)?
    };
    let response = link
        .request(operation)
        .await
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    let [review]: [Offer; 1] = offers(response)?.try_into().ok().context(UNAVAILABLE)?;
    ensure!(
        review.workspace_id == pin.workspace_id
            && review.experiment_id == experiment
            && pin.expires_ms > Utc::now().timestamp_millis(),
        UNAVAILABLE
    );
    check(auth, body).await?;
    let mut payload = json!({"workspaceId":body["workspaceId"],"registrationId":registration,
        "hostId":host,"experimentId":experiment,"hubMeasurement":pin,
        "binding":review.binding,"baselineCommit":review.baseline_commit,"title":review.title});
    if managed {
        payload["managed"] = json!(true);
    }
    Ok(payload)
}

pub(super) async fn reservation(monitor: &Monitor, launch: bool) -> Result<String> {
    let node = &monitor.task.node;
    let expected = scheduled_id(
        node.hub_measurement.as_ref().context(UNAVAILABLE)?,
        node.experiment_id.as_deref().context(UNAVAILABLE)?,
        node.host_id.as_deref().context(UNAVAILABLE)?,
    )?;
    let guard = monitor.clone();
    monitor
        .authority
        .host
        .db
        .call(move |db| {
            let task = &guard.task;
            if launch {
                ensure!(
                    measurement_owner(&guard.authority, &task.node) && guard.current(db, true)?,
                    UNAVAILABLE
                );
                db.bind_swarm_hub_measurement(
                    task,
                    &guard.worker,
                    &expected,
                    &Utc::now().to_rfc3339(),
                )?;
            }
            ensure!(
                db.paired_hub_measurement_reservation(&task.attempt.id, &guard.worker)?
                    .as_ref()
                    == Some(&expected),
                "Missing reservation for this Hub transfer"
            );
            Ok(expected)
        })
        .await
}
