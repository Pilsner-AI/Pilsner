#![cfg(unix)]

use pilsner_providers::{LaunchRequest, Provider, ProviderError, ProviderEvent, launch};
use std::{path::Path, time::Duration};
use tokio::time::timeout;

fn request(cwd: &Path, mode: &str) -> LaunchRequest {
    let mut request = LaunchRequest::new(Provider::Muse, cwd, "fixture prompt");
    request.command = Some("python3".into());
    request.args = vec![
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/muse_fixture.py").into(),
        "fixture-base".into(),
    ];
    request.env.insert("MUSE_FIXTURE".into(), mode.into());
    request.model = Some("fixture-model".into());
    request.muse_mode = Some("denyUnmatched".into());
    request.thinking_option_id = Some("high".into());
    request.timeout = Some(Duration::from_secs(4));
    if matches!(mode, "resume" | "wrong-session" | "pending") {
        request.session_id = Some("fixture-session".into());
    }
    request
}

#[tokio::test]
async fn muse_streams_a_new_or_resumed_turn_once() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().canonicalize().unwrap();
    for mode in ["start", "resume"] {
        let mut run = launch(request(&cwd, mode)).await.unwrap();
        let events = timeout(Duration::from_secs(6), async {
            let mut events = Vec::new();
            while let Some(event) = run.events.recv().await {
                events.push(event);
            }
            events
        })
        .await
        .unwrap();
        assert_eq!(
            events,
            [
                ProviderEvent::SessionStarted {
                    session_id: "fixture-session".into()
                },
                ProviderEvent::TextDelta {
                    text: "Hello".into()
                },
                ProviderEvent::TextDelta {
                    text: " world".into()
                },
                ProviderEvent::Completed,
            ],
            "{mode}"
        );
    }
}

#[tokio::test]
async fn muse_only_confirms_cancellation_after_ack_and_matching_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let mut run = launch(request(&temp.path().canonicalize().unwrap(), "cancel"))
        .await
        .unwrap();
    timeout(Duration::from_secs(6), async {
        assert!(matches!(
            run.events.recv().await,
            Some(ProviderEvent::SessionStarted { .. })
        ));
        assert_eq!(
            run.events.recv().await,
            Some(ProviderEvent::TextDelta {
                text: "ready".into()
            })
        );
        run.control.cancel().await.unwrap();
        assert_eq!(run.events.recv().await, Some(ProviderEvent::Cancelled));
        assert_eq!(run.events.recv().await, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn muse_rejects_unverified_setup_queued_turns_and_approvals() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().canonicalize().unwrap();
    for (mode, expected) in [
        ("wrong-schema", "schema"),
        ("wrong-session", "idle workspace"),
        ("pending", "idle workspace"),
        ("queued", "requested turn"),
        ("approval", "interactive"),
        ("timeout", "before its deadline"),
    ] {
        let mut req = request(&cwd, mode);
        if mode == "timeout" {
            req.timeout = Some(Duration::from_millis(300));
        }
        let mut run = launch(req).await.unwrap();
        let terminal = timeout(Duration::from_secs(6), async {
            while let Some(event) = run.events.recv().await {
                if event.is_terminal() {
                    return event;
                }
            }
            panic!("provider did not settle")
        })
        .await
        .unwrap();
        assert!(
            matches!(terminal, ProviderEvent::Failed {message}
            if message.contains(expected) && !message.contains("fixture-private")),
            "{mode}"
        );
    }
    let mut req = request(&cwd, "unused");
    req.command = Some("/nonexistent-fixture".into());
    req.muse_mode = Some("allowAll".into());
    assert!(matches!(launch(req).await, Err(ProviderError::Protocol(_))));
}
