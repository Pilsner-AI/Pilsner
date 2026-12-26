//! Owner-only update wire adapter for the signed installer.
use super::{Host, WebSocket, lifecycle, protocol_error, session_frame};
use crate::{PendingDaemonUpdate, RestartReservation, access::Principal};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

pub(super) const REQUEST: &str = "daemon.update.request";
const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(super) fn authorized(host: &Host, actor: &Principal, owner: bool) -> bool {
    lifecycle::restart_authorized(host, actor, owner)
        && actor
            .check(host.policy.as_ref(), REQUEST, &Value::Null)
            .is_ok()
}

pub(super) enum Event {
    Installing(oneshot::Sender<()>),
    Finished(Result<(RestartReservation, PendingDaemonUpdate)>),
}

struct Job {
    id: String,
    live: Arc<AtomicBool>,
    task: JoinHandle<()>,
    events: mpsc::Receiver<Event>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
        self.task.abort();
    }
}

#[derive(Default)]
pub(super) struct Operation(Option<Job>);

impl Operation {
    pub(super) async fn start(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        owner: bool,
        ws: &mut WebSocket,
        input: &Value,
        bytes: usize,
    ) -> Result<()> {
        let Some(id) = input["requestId"].as_str().filter(|id| {
            !id.trim().is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
        }) else {
            return flush(
                ws,
                protocol_error(&Value::Null, "Invalid daemon update request"),
            )
            .await;
        };
        if bytes > 4096
            || !input.as_object().is_some_and(|object| {
                object
                    .keys()
                    .all(|key| matches!(key.as_str(), "type" | "requestId"))
            })
        {
            return flush(ws, failure(id, "Invalid daemon update request")).await;
        }
        if !authorized(host, actor, owner) {
            return flush(ws, failure(id, "Daemon update requires the local owner")).await;
        }
        if host.updater.is_none() {
            return flush(ws, failure(id, "Signed daemon update is unavailable")).await;
        }
        if let Some(job) = &self.0 {
            return if job.id == id {
                Ok(())
            } else {
                flush(ws, failure(id, "Another daemon update is running")).await
            };
        }
        let Some(reservation) = host.prepare_restart().await else {
            return flush(ws, failure(id, "Daemon lifecycle is unavailable or busy")).await;
        };
        ensure!(
            authorized(host, actor, owner),
            "Daemon update authority changed"
        );
        flush(ws, progress(id, "starting")).await?;
        ensure!(
            authorized(host, actor, owner),
            "Daemon update authority changed"
        );
        flush(ws, progress(id, "downloading")).await?;

        let host = host.clone();
        let actor = actor.clone();
        let live = Arc::new(AtomicBool::new(true));
        let active = live.clone();
        let (tx, events) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            let outcome = async {
                let stage = host.updater.as_ref().expect("updater checked")().await?;
                let (proceed, wait) = oneshot::channel();
                tx.send(Event::Installing(proceed))
                    .await
                    .map_err(|_| anyhow::anyhow!("Update requester disconnected"))?;
                wait.await?;
                tokio::task::spawn_blocking(move || {
                    let allow =
                        move || active.load(Ordering::Acquire) && authorized(&host, &actor, owner);
                    let update = stage(Box::new(allow))?;
                    Ok::<_, anyhow::Error>((reservation, update))
                })
                .await?
            }
            .await;
            let _ = tx.send(Event::Finished(outcome)).await;
        });
        self.0 = Some(Job {
            id: id.into(),
            live,
            task,
            events,
        });
        Ok(())
    }

    pub(super) async fn next(&mut self) -> Event {
        match &mut self.0 {
            Some(job) => {
                job.events.recv().await.unwrap_or_else(|| {
                    Event::Finished(Err(anyhow::anyhow!("Update worker stopped")))
                })
            }
            None => std::future::pending().await,
        }
    }

    pub(super) async fn deliver(
        &mut self,
        host: &Host,
        actor: &Principal,
        owner: bool,
        ws: &mut WebSocket,
        event: Event,
    ) -> Result<bool> {
        let job = self.0.as_ref().expect("event without update");
        let allowed = || authorized(host, actor, owner);
        ensure!(allowed(), "Daemon update authority changed");
        let id = &job.id;
        match event {
            Event::Installing(proceed) => {
                flush(ws, progress(id, "installing")).await?;
                ensure!(allowed(), "Daemon update authority changed");
                let _ = proceed.send(());
                Ok(false)
            }
            Event::Finished(Err(_)) => {
                flush(
                    ws,
                    failure(id, "Could not verify or install the signed daemon update"),
                )
                .await?;
                self.0 = None;
                Ok(false)
            }
            Event::Finished(Ok((reservation, update))) => {
                flush(ws, progress(id, "complete")).await?;
                ensure!(allowed(), "Daemon update authority changed");
                flush(ws, response(id, Some(&update.version), None)).await?;
                ensure!(allowed(), "Daemon update authority changed");
                ensure!(
                    host.request_replacement((reservation, Some(update))),
                    "Daemon stopped during update acknowledgement"
                );
                Ok(true)
            }
        }
    }
}

async fn flush(ws: &mut WebSocket, frame: Value) -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(2),
        ws.send_text(serde_json::to_string(&frame)?),
    )
    .await??;
    Ok(())
}

fn progress(id: &str, phase: &str) -> Value {
    session_frame(
        "daemon.update.progress",
        json!({"requestId":id,"phase":phase}),
    )
}

fn response(id: &str, version: Option<&str>, error: Option<&str>) -> Value {
    session_frame(
        "daemon.update.response",
        json!({
            "requestId":id, "success":version.is_some(), "error":error,
            "previousVersion":version.map(|_| VERSION), "newVersion":version,
        }),
    )
}

fn failure(id: &str, error: &str) -> Value {
    response(id, None, Some(error))
}
