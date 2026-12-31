//! Admit one bounded experiment schedule under a live, scoped Hub lease.
use super::*;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use pilsner_domain::experiment::HubExperimentDispatch;

static CONNECTIONS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

pub(crate) async fn dispatch(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    Json(request): Json<HubExperimentDispatch>,
) -> Response {
    if host.remote_listener
        || !host.listen.ip().is_loopback()
        || headers.contains_key(header::ORIGIN)
        || !super::hub_execution::one(&headers, "authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|value| bool::from(value.as_bytes().ct_eq(host.token.as_bytes())))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    match admit(host, &request, None).await {
        Ok(receipt) => Json(receipt).into_response(),
        Err(code) => code.into_response(),
    }
}

pub(super) async fn admit(
    host: Arc<Host>,
    request: &HubExperimentDispatch,
    pickup: Option<Arc<hub_pickup::Permit>>,
) -> std::result::Result<Value, StatusCode> {
    admit_reviewed(host, request, pickup, None, None).await
}

pub(super) async fn admit_reviewed(
    host: Arc<Host>,
    request: &HubExperimentDispatch,
    pickup: Option<Arc<hub_pickup::Permit>>,
    swarm: Option<swarm::hub_measurement::Binding>,
    paired: Option<experiments::PairedHub>,
) -> std::result::Result<Value, StatusCode> {
    let forbidden = || Err(StatusCode::FORBIDDEN);
    if paired
        .as_ref()
        .is_some_and(|pair| pickup.is_none() || swarm.is_some() || !pair.matches(request))
        || request.run_id.is_nil()
        || request.lease_token.len() != 64
        || !request.target.valid()
        || request.target.target_host_id != host.server_id
    {
        return forbidden();
    }
    let Ok(_slot) = CONNECTIONS.try_acquire() else {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    };
    let Ok(origin @ (Origin::Local | Origin::ManagedLocal)) = host.policy.bind(Origin::Local)
    else {
        return forbidden();
    };
    let actor = access::Principal {
        origin,
        session: None,
    };
    if actor
        .check(host.policy.as_ref(), "connect", &Value::Null)
        .is_err()
    {
        return forbidden();
    }
    let home = host.home.clone();
    let Ok(Ok(Some(worker))) =
        tokio::task::spawn_blocking(move || pilsner_hub_connector::load(&home)).await
    else {
        return forbidden();
    };
    if pickup
        .as_ref()
        .is_some_and(|p| !p.matches(&worker, request))
        || swarm
            .as_ref()
            .is_some_and(|s| !s.matches(&worker, request) || pickup.is_some())
        || worker.id != request.target.worker
        || !worker.workspaces.contains(&request.workspace)
    {
        return forbidden();
    }
    let binding = match pilsner_hub_connector::status::experiment_binding(
        &worker,
        request.run_id,
        &request.lease_token,
    )
    .await
    {
        Ok(Some(binding)) => binding,
        Ok(None) => return forbidden(),
        Err(_) => return Err(StatusCode::SERVICE_UNAVAILABLE),
    };
    if binding.target != request.target || binding.workspace != request.workspace {
        return forbidden();
    }
    let expected = pilsner_automation::Target::Experiment {
        experiment_id: binding.target.experiment_id,
        workspace_id: binding.workspace,
        target_host_id: binding.target.target_host_id,
    };
    let schedule_id = binding.target.schedule_id;
    let expires_ms = binding.expires_ms;
    let home = host.home.clone();
    let lookup = schedule_id.clone();
    let (mut store, schedule) = match tokio::task::spawn_blocking(move || -> Result<_> {
        let store = pilsner_automation::Store::open(&home)?;
        let schedule = store.get(&lookup)?;
        Ok((store, schedule))
    })
    .await
    {
        Ok(Ok(pair)) => pair,
        _ => return forbidden(),
    };
    if schedule.spec.target != expected
        || ((swarm.is_some() || paired.is_some()) && !swarm::hub_measurement::one_shot(&schedule))
        || pickup
            .as_ref()
            .is_some_and(|p| !p.matches_schedule(&schedule))
    {
        return forbidden();
    }
    let (_, args) = schedule.spec.request();
    let policy = Arc::clone(&host);
    let principal = actor.clone();
    let scope = args.clone();
    if host
        .db
        .call(move |db| {
            experiments::authorize_schedule(db, &policy, &principal, &scope)?;
            experiments::authorize_hub_schedule(policy.policy.as_ref(), &principal, &scope)
        })
        .await
        .is_err()
    {
        return forbidden();
    }
    let home = host.home.clone();
    let run = binding.run_id;
    let approval = pickup.clone();
    let reserve = tokio::task::spawn_blocking(move || -> Result<_> {
        let guard = pilsner_hub_connector::RegistrationGuard::acquire(&home)?;
        ensure!(
            matches!(guard.current()?, Some(pilsner_hub_connector::Record::Registered(active))
            if active == worker),
            "Hub worker changed"
        );
        let now = chrono::Utc::now();
        ensure!(
            now.timestamp_millis() < expires_ms,
            "Hub experiment lease has expired"
        );
        let _live = approval.as_ref().map(|p| p.admitting()).transpose()?;
        let attempt = store.begin_hub_experiment(
            &schedule_id,
            &expected,
            &worker.origin,
            worker.id,
            run,
            now.timestamp(),
        )?;
        Ok((store, attempt, guard))
    })
    .await;
    let (mut store, attempt, guard) = match reserve {
        Ok(Ok(parts)) => parts,
        Ok(Err(error)) if error.is::<std::fs::TryLockError>() => {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        _ => return forbidden(),
    };
    let outcome = experiments::launch_reserved(
        &host,
        &actor,
        args,
        &attempt.invocation.key,
        attempt.invocation.schedule.expires_at,
        Some(experiments::HubDispatch {
            replay_only: attempt.replay,
            lease_expires_ms: expires_ms,
            pickup,
            swarm,
            paired,
        }),
    )
    .await;
    let receipt = outcome.as_ref().ok().cloned();
    if !attempt.accepted {
        let finished = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            store.finish(
                attempt.invocation,
                receipt.as_ref(),
                chrono::Utc::now().timestamp(),
            )
        })
        .await;
        if !matches!(finished, Ok(Ok(()))) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
    }
    outcome.map_err(|_| StatusCode::CONFLICT)
}
