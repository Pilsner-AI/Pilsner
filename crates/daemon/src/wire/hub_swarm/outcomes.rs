//! Re-read durable local results until the same enrolled Hub acknowledges them.
use super::*;
use pilsner_automation::HubWorkflowOutcome;
use pilsner_domain::{
    experiment::ExperimentRunStatus,
    hub_outcome::{NoticeReport, OutcomeReport, WorkflowKind, WorkflowOutcome},
    swarm::SwarmRunStatus,
};
use pilsner_hub_connector::status::workflow_outcomes;

fn terminal(db: &pilsner_storage::Store, receipt: &HubWorkflowOutcome) -> Option<WorkflowOutcome> {
    let local = &receipt.local_run;
    if WorkflowKind::Research.valid_local_run(local) {
        match db.experiment_run(local).ok()?.status {
            ExperimentRunStatus::Kept => Some(WorkflowOutcome::Completed),
            ExperimentRunStatus::Discarded => Some(WorkflowOutcome::Discarded),
            ExperimentRunStatus::Crashed => Some(WorkflowOutcome::Failed),
            ExperimentRunStatus::Canceled => Some(WorkflowOutcome::Canceled),
            _ => None,
        }
    } else if WorkflowKind::Swarm.valid_local_run(local) {
        match db.swarm_run(local).ok()?.status {
            SwarmRunStatus::Completed => Some(WorkflowOutcome::Completed),
            SwarmRunStatus::Failed => Some(WorkflowOutcome::Failed),
            SwarmRunStatus::Canceled => Some(WorkflowOutcome::Canceled),
            _ => None,
        }
    } else {
        None
    }
}

async fn poll(host: &Host, worker: &Registration, after: &mut String) -> Result<()> {
    let home = host.home.clone();
    let cursor = after.clone();
    let origin = worker.origin.clone();
    let worker_id = worker.id;
    let receipts = tokio::task::spawn_blocking(move || {
        Store::hub_workflow_outcomes(&home, &origin, worker_id, &cursor, Utc::now().timestamp())
    })
    .await??;
    *after = if receipts.len() == 24 {
        receipts
            .last()
            .map(|row| row.invocation.clone())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let allowed = worker.workspaces.clone();
    let mut reports = host
        .db
        .call(move |db| {
            let mut reports = Vec::new();
            let now = Utc::now().to_rfc3339();
            for receipt in receipts
                .into_iter()
                .filter(|row| allowed.contains(&row.workspace))
            {
                let kind = if WorkflowKind::Research.valid_local_run(&receipt.local_run) {
                    WorkflowKind::Research
                } else if WorkflowKind::Swarm.valid_local_run(&receipt.local_run) {
                    WorkflowKind::Swarm
                } else {
                    continue;
                };
                let outcome = terminal(db, &receipt);
                let notices = db
                    .hub_workflow_notices(&receipt.local_run, &receipt.workspace, kind, &now)
                    .map(|notices| {
                        notices
                            .into_iter()
                            .filter(|notice| receipt.notices_ack & notice.bit() == 0)
                            .collect::<Vec<_>>()
                    });
                if notices.is_err() {
                    tracing::debug!("Hub workflow notice lookup unavailable");
                }
                if outcome.is_some() || notices.as_ref().is_ok_and(|items| !items.is_empty()) {
                    reports.push((receipt, notices, outcome, false));
                }
            }
            Ok(reports)
        })
        .await?;
    if reports.is_empty() {
        return Ok(());
    }
    ensure!(current_worker(host).await? == *worker, UNAVAILABLE);
    // A retained local receipt does not authorize delivery after Hub revocation.
    status::verify(worker).await?;
    // Send terminal results for the whole page before attempting optional notices.
    // Budget and evaluator notices can still be accepted after a terminal report.
    for (receipt, _, outcome, outcome_ack) in &mut reports {
        let Some(outcome) = *outcome else {
            continue;
        };
        ensure!(current_worker(host).await? == *worker, UNAVAILABLE);
        *outcome_ack = workflow_outcomes::report(
            worker,
            receipt.run,
            &OutcomeReport {
                local_run_id: receipt.local_run.clone(),
                outcome,
            },
        )
        .await
        .is_ok();
        if !*outcome_ack {
            tracing::debug!("Hub workflow outcome not yet confirmed");
        }
    }
    for (receipt, notices, _, outcome_ack) in reports {
        let Ok(notices) = notices else {
            continue;
        };
        let mut notices_ack = true;
        for notice in notices {
            ensure!(current_worker(host).await? == *worker, UNAVAILABLE);
            if workflow_outcomes::notice(
                worker,
                receipt.run,
                &NoticeReport {
                    local_run_id: receipt.local_run.clone(),
                    notice,
                },
            )
            .await
            .is_ok()
            {
                let home = host.home.clone();
                let invocation = receipt.invocation.clone();
                notices_ack &= tokio::task::spawn_blocking(move || {
                    Store::open(&home)?.acknowledge_hub_notice(&invocation, notice.bit())
                })
                .await
                .is_ok_and(|result| result.is_ok());
            } else {
                notices_ack = false;
            }
        }
        if !notices_ack {
            tracing::debug!("Hub workflow notice not yet confirmed");
        }
        if outcome_ack && notices_ack {
            let home = host.home.clone();
            let finished = tokio::task::spawn_blocking(move || {
                Store::open(&home)?.finish_hub_workflow(&receipt.invocation)
            })
            .await
            .is_ok_and(|result| result.is_ok());
            if !finished {
                tracing::debug!("Hub workflow acknowledgement unavailable");
            }
        }
    }
    Ok(())
}

pub(super) async fn run(host: Arc<Host>) {
    let mut stop = host.stop.subscribe();
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut after = String::new();
    let mut identity = None;
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|state| *state) => break,
            _ = timer.tick() => {}
        }
        let Ok(worker) = current_worker(&host).await else {
            continue;
        };
        let scope = (worker.origin.clone(), worker.id, worker.grant_revision);
        if identity.as_ref() != Some(&scope) {
            identity = Some(scope);
            after.clear();
        }
        if poll(&host, &worker, &mut after).await.is_err() {
            tracing::debug!("Hub workflow outcome report unavailable");
        }
    }
}
