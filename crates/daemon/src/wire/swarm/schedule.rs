//! Local timers may queue a reviewed DAG. They do not dispatch nodes or cast votes.
use super::*;
use pilsner_automation::Store as Schedules;

pub(crate) const DISPATCH: &str = "swarm.schedule.dispatch";

/// Both the host and the standalone service advance the same due row under
/// one dispatch lock. Only a live local binding can admit the reserved run.
pub(crate) async fn serve(host: Arc<Host>) {
    if host.remote_listener || !host.listen.ip().is_loopback() {
        return;
    }
    let mut stop = host.stop.subscribe();
    let started = Utc::now().timestamp();
    let mut poll = tokio::time::interval(Duration::from_secs(1));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return,
            _ = poll.tick() => {}
        }
        for _ in 0..16 {
            if *stop.borrow() {
                return;
            }
            match tick(&host, started).await {
                Ok(true) => continue,
                Ok(false) => break,
                Err(_) => {
                    tracing::debug!("Swarm timer could not confirm dispatch");
                    break;
                }
            }
        }
    }
}

async fn tick(host: &Arc<Host>, started: i64) -> Result<bool> {
    let home = host.home.clone();
    let Some((mut store, run)) = tokio::task::spawn_blocking(move || {
        Schedules::due_swarm(&home, started, Utc::now().timestamp())
    })
    .await??
    else {
        return Ok(false);
    };
    let outcome = async {
        let actor = Principal {
            origin: host.policy.bind(Origin::Local)?,
            session: None,
        };
        let (method, params) = run.schedule.spec.request();
        ensure!(method == DISPATCH, "unexpected timer target");
        let token = run
            .dispatch_token()
            .context("missing scheduler dispatch token")?;
        dispatch(host, &actor, params, run.key.clone(), token.to_owned()).await
    }
    .await;
    tokio::task::spawn_blocking(move || -> Result<bool> {
        store.finish(run, outcome.as_ref().ok(), Utc::now().timestamp())?;
        Ok(true)
    })
    .await?
}

pub(crate) fn owner(h: &Host, actor: &Principal) -> bool {
    !h.remote_listener
        && h.listen.ip().is_loopback()
        && actor.session.is_none()
        && matches!(actor.origin, Origin::Local | Origin::ManagedLocal)
        && !*h.stop.borrow()
}

fn scope(db: &Store, h: &Host, actor: &Principal, swarm: &str, action: &str) -> Result<Value> {
    ensure!(owner(h, actor), "Swarm schedules require the local owner");
    let ws = db.workspace(&db.swarm_workspace(swarm)?)?;
    ensure!(!ws.archived, "Swarm workspace is archived");
    let params = json!({"swarmId":swarm, "workspaceId":ws.id, "targetHostId":h.server_id,
        "policyRevision":db.swarm_policy_revision(swarm)?, "definitionDigest":db.scheduled_swarm_digest(swarm)?});
    let policy = h.policy.as_ref();
    actor.check(
        policy,
        "workspace.get",
        &json!({"id":ws.id,"workspaceId":ws.id,"cwd":ws.cwd,"projectId":ws.project_id}),
    )?;
    actor.check(policy, "workspace.swarm.inspect.request", &params)?;
    actor.check(policy, "workspace.swarm.control.request", &json!({"action":"run","workspaceId":ws.id,
        "swarmId":swarm,"targetHostId":h.server_id,"expectedPolicyRevision":params["policyRevision"],
        "expectedDefinitionDigest":params["definitionDigest"]}))?;
    actor.check(policy, action, &params)?;
    actor.check(policy, DISPATCH, &params)?;
    Ok(params)
}

pub(super) fn digest(db: &Store, auth: &Authority, swarm: &str) -> Option<Value> {
    if !auth.caps.local_owner {
        return None;
    }
    let mut checked = scope(db, &auth.host, &auth.principal, swarm, "schedule/create").ok()?;
    Some(checked["definitionDigest"].take())
}

pub(crate) fn verify(
    db: &Store,
    h: &Host,
    actor: &Principal,
    params: &Value,
    action: &str,
) -> Result<()> {
    let swarm = field(params, "swarmId", 256)?;
    ensure!(
        &scope(db, h, actor, swarm, action)? == params,
        "Swarm definition, host or policy changed. Review the workflow and create a new schedule."
    );
    Ok(())
}

pub(crate) async fn review(
    h: &Arc<Host>,
    actor: &Principal,
    params: Value,
    action: &'static str,
) -> Result<()> {
    let host = h.clone();
    let principal = actor.clone();
    h.db.call(move |db| verify(db, &host, &principal, &params, action))
        .await
}

pub(crate) async fn dispatch(
    h: &Arc<Host>,
    actor: &Principal,
    params: Value,
    key: String,
    token: String,
) -> Result<Value> {
    ensure!(owner(h, actor), "Swarm schedules require the local owner");
    let home = h.home.clone();
    let (params, key, expires) = tokio::task::spawn_blocking(move || -> Result<_> {
        let expiry = Schedules::swarm_dispatch(&home, &key, &token, &params)?
            .context("a Swarm schedule must expire")?;
        Ok((params, key, expiry))
    })
    .await??;
    let host = h.clone();
    let actor = actor.clone();
    h.db.call(move |db| {
        verify(db, &host, &actor, &params, "schedule/run-once")?;
        let now = Utc::now();
        ensure!(expires > now.timestamp(), "Swarm schedule expired");
        let run = db.start_scheduled_swarm(
            field(&params, "swarmId", 256)?,
            &key,
            revision(&params, "policyRevision")?,
            field(&params, "definitionDigest", 64)?,
            &now.to_rfc3339(),
        )?;
        Ok(json!({"swarmRunId":run.id}))
    })
    .await
}
