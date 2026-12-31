//! Deterministic approval fixtures exercising the regular permission lifecycle.
use crate::{
    PermissionChoice, PermissionListener, PermissionReason, ProviderControl, ProviderError,
    ProviderEvent, ProviderRun,
    permission::Permissions,
    process::{Control, Operation},
};
use tokio::{sync::mpsc, time::sleep_until};

pub(crate) const PLAN_TEXT: &str =
    "1. Add the (c) README note.\n2. Run --name=\"my repo\".\n3. Verify ---buzz in the diff.";

pub(crate) enum Fixture {
    Plan,
}

impl Fixture {
    pub fn from_prompt(prompt: &str) -> Option<Self> {
        let words = prompt.trim().trim_end_matches('.').to_ascii_lowercase();
        matches!(
            words.as_str(),
            "emit synthetic plan approval" | "emit a synthetic plan approval"
        )
        .then_some(Self::Plan)
    }

    pub fn start(
        self,
        session_id: Option<String>,
        listener: Option<PermissionListener>,
    ) -> ProviderRun {
        let (events, stream) = mpsc::channel(128);
        let (controls, mut control) = mpsc::channel::<Control>(16);
        tokio::spawn(async move {
            if events
                .send(ProviderEvent::SessionStarted {
                    session_id: session_id.unwrap_or_else(|| "mock-session".into()),
                })
                .await
                .is_err()
            {
                return;
            }
            let mut permissions = Permissions::new(listener);
            let pending = match self {
                Self::Plan => permissions.offer_mock_plan(),
            };
            let mut waiting = pending.is_some();
            if !waiting && events.send(ProviderEvent::Completed).await.is_err() {
                return;
            }
            loop {
                let watch = permissions.listener_watch();
                let deadline = permissions.next_deadline();
                tokio::select! {
                    biased;
                    _ = events.closed() => return,
                    next = control.recv() => {
                        let Some(next) = next else { return };
                        match next.op {
                            Operation::ContinueBackground(..) | Operation::StopNativeJob(_) => {
                                let _ = next.reply.send(Err(ProviderError::Unsupported("Claude background work")));
                            }
                            Operation::Permission(id, decision) => match permissions.resolve(id, decision) {
                                Ok(result) => {
                                    let approved = result.choice() == PermissionChoice::AllowOnce;
                                    result.delivered();
                                    let _ = next.reply.send(Ok(()));
                                    waiting = false;
                                    if approved && events.send(ProviderEvent::TextDelta {
                                        text: "Synthetic plan approval resolved".into(),
                                    }).await.is_err() {
                                        return;
                                    }
                                    if events.send(ProviderEvent::Completed).await.is_err() {
                                        return;
                                    }
                                }
                                Err(error) => { let _ = next.reply.send(Err(error)); }
                            }
                            Operation::Cancel | Operation::InterruptExact => {
                                for result in permissions.cancel_all(PermissionReason::Cancelled) {
                                    result.delivered();
                                }
                                let sent = events.send(ProviderEvent::Cancelled).await;
                                let _ = next.reply.send(sent.map_err(|_| ProviderError::Closed));
                                return;
                            }
                            Operation::Steer(text) => {
                                let sent = events.send(ProviderEvent::TextDelta { text: format!("Fixture received: {text}") }).await;
                                let _ = next.reply.send(sent.map_err(|_| ProviderError::Closed));
                                if !waiting && events.send(ProviderEvent::Completed).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    _ = async { sleep_until(deadline.expect("deadline")).await }, if deadline.is_some() => {
                        for result in permissions.expire() {
                            result.delivered();
                        }
                        waiting = false;
                        if events.send(ProviderEvent::Completed).await.is_err() {
                            return;
                        }
                    }
                    _ = async { watch.expect("permission listener").closed().await }, if waiting => {
                        for result in permissions.cancel_all(PermissionReason::NoListener) {
                            result.delivered();
                        }
                        waiting = false;
                        if events.send(ProviderEvent::Completed).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        ProviderRun {
            events: stream,
            control: ProviderControl(controls),
        }
    }
}
