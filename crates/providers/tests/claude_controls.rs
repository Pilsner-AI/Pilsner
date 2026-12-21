#![cfg(unix)]

use pilsner_providers::{
    LaunchRequest, PermissionChoice, PermissionDecision, PermissionEvent, PermissionListener,
    PermissionReason, PermissionRequest, PermissionResolution, Provider, ProviderEvent,
    ProviderRun, launch, launch_with_permissions,
};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tokio::{sync::mpsc, time::timeout};

const PRIVATE: &str = "claude-control-private";
const LIMIT: Duration = Duration::from_secs(8);

fn request(path: &Path, mode: &str, deadline: Duration) -> LaunchRequest {
    let mut request = LaunchRequest::new(Provider::Claude, path, "fixture prompt");
    request.command = Some("/usr/bin/python3".into());
    request.args = vec![
        "-B".into(),
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/claude_controls.py").into(),
        mode.into(),
    ];
    request.timeout = Some(deadline);
    request
}

async fn observe(
    path: &Path,
    mode: &str,
    run_timeout: Duration,
    decision_timeout: Duration,
) -> (ProviderRun, mpsc::Receiver<PermissionEvent>) {
    let (sender, receiver) = mpsc::channel(8);
    let run = launch_with_permissions(
        request(path, mode, run_timeout),
        PermissionListener::new(sender, decision_timeout),
    )
    .await
    .unwrap();
    (run, receiver)
}

fn frames(path: &Path) -> Vec<Value> {
    fs::read_to_string(path.join("claude-events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn take_events(run: &mut ProviderRun) -> Vec<ProviderEvent> {
    timeout(LIMIT, async {
        let mut events = Vec::new();
        while let Some(event) = run.events.recv().await {
            events.push(event);
        }
        assert!(events.last().is_some_and(ProviderEvent::is_terminal));
        events
    })
    .await
    .unwrap()
}

async fn requested(events: &mut mpsc::Receiver<PermissionEvent>) -> PermissionRequest {
    match timeout(LIMIT, events.recv()).await.unwrap().unwrap() {
        PermissionEvent::Requested { request } => request,
        other => panic!("expected request, found {other:?}"),
    }
}

async fn resolved(events: &mut mpsc::Receiver<PermissionEvent>) -> PermissionResolution {
    match timeout(LIMIT, events.recv()).await.unwrap().unwrap() {
        PermissionEvent::Resolved { resolution } => resolution,
        other => panic!("expected resolution, found {other:?}"),
    }
}

#[tokio::test]
async fn rejected_or_uncorrelated_claude_init_never_submits_the_prompt() {
    for (mode, expected) in [
        ("init-error", "refused stream initialization"),
        ("init-mismatch", "before its deadline"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut run, mut permissions) = observe(
            tmp.path(),
            mode,
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await;
        let events = take_events(&mut run).await;
        assert!(
            matches!(&events[..], [ProviderEvent::Failed { message }]
                if message.contains(expected) && !message.contains(PRIVATE)),
            "{mode}: {events:?}"
        );
        assert!(permissions.recv().await.is_none());
        let input = frames(tmp.path());
        assert_eq!(input[0]["request"]["subtype"], "initialize");
        assert!(input.iter().skip(1).all(|frame| frame["type"] == "eof"));
    }
}

#[tokio::test]
async fn claude_without_listener_uses_the_one_shot_frame_and_closes_stdin() {
    let tmp = tempfile::tempdir().unwrap();
    let mut run = launch(request(tmp.path(), "one-shot", Duration::from_secs(5)))
        .await
        .unwrap();
    assert_eq!(
        take_events(&mut run).await,
        [
            ProviderEvent::SessionStarted {
                session_id: "claude-fixture".into(),
            },
            ProviderEvent::TextDelta {
                text: "one shot".into()
            },
            ProviderEvent::Native {
                kind: "result".into(),
                payload: json!({
                    "type":"result", "subtype":"success", "session_id":"claude-fixture",
                    "is_error":false, "result":"one shot"
                }),
            },
            ProviderEvent::Completed,
        ]
    );
    let input = frames(tmp.path());
    assert_eq!(input.len(), 2);
    assert_eq!(input[0]["type"], "user");
    assert_eq!(input[1]["type"], "eof");
}

#[tokio::test]
async fn claude_question_echoes_never_become_provider_events() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut run, mut permissions) = observe(
        tmp.path(),
        "private-echo",
        Duration::from_secs(5),
        Duration::from_secs(4),
    )
    .await;
    let question = requested(&mut permissions).await;
    assert!(question.accepts_input);
    assert!(question.questions.is_some());
    assert!(!serde_json::to_string(&question).unwrap().contains(PRIVATE));
    let input = json!({"answers":{"Topic":format!("{PRIVATE}-answer")}});
    run.control
        .resolve_permission(
            question.id,
            PermissionDecision::new(PermissionChoice::AllowOnce, Some(input), None).unwrap(),
        )
        .await
        .unwrap();
    let resolution = resolved(&mut permissions).await;
    assert_eq!(resolution.id, question.id);
    assert_eq!(resolution.choice, PermissionChoice::AllowOnce);
    let events = take_events(&mut run).await;
    assert_eq!(
        events,
        [
            ProviderEvent::SessionStarted {
                session_id: "claude-fixture".into()
            },
            ProviderEvent::TextDelta {
                text: "ordinary reply".into()
            },
            ProviderEvent::Completed,
        ]
    );
    assert!(permissions.recv().await.is_none());
    let input = frames(tmp.path());
    let native = &input[2]["response"]["response"]["updatedInput"];
    assert_eq!(
        native["answers"][format!("{PRIVATE}-question")],
        format!("{PRIVATE}-answer")
    );
}

#[tokio::test]
async fn claude_permission_deadline_denies_once_and_releases_the_next_callback() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut run, mut permissions) = observe(
        tmp.path(),
        "permit-timeout",
        Duration::from_secs(6),
        Duration::from_millis(300),
    )
    .await;
    let first = requested(&mut permissions).await;
    assert_eq!(
        resolved(&mut permissions).await,
        PermissionResolution {
            id: first.id,
            choice: PermissionChoice::Deny,
            reason: PermissionReason::Timeout,
            message: None,
        }
    );
    assert!(
        run.control
            .resolve_permission(first.id, PermissionChoice::AllowOnce)
            .await
            .is_err()
    );
    let second = requested(&mut permissions).await;
    assert_ne!(first.id, second.id);
    assert_eq!(resolved(&mut permissions).await.id, second.id);
    assert_eq!(
        take_events(&mut run).await.last(),
        Some(&ProviderEvent::Completed)
    );
    let input = frames(tmp.path());
    let decisions: Vec<_> = input[2..]
        .iter()
        .map(|frame| frame["response"]["request_id"].as_str().unwrap())
        .collect();
    assert_eq!(decisions, ["withdrawable", "successor"]);
    assert!(permissions.recv().await.is_none());
}

#[tokio::test]
async fn claude_turn_cancel_and_turn_deadline_settle_one_pending_callback() {
    for mode in ["turn-cancel", "turn-timeout"] {
        let tmp = tempfile::tempdir().unwrap();
        let cancel = mode == "turn-cancel";
        let (mut run, mut permissions) = observe(
            tmp.path(),
            mode,
            Duration::from_secs(if cancel { 5 } else { 2 }),
            Duration::from_secs(5),
        )
        .await;
        let request = requested(&mut permissions).await;
        if cancel {
            run.control.cancel().await.unwrap();
        }
        assert_eq!(
            resolved(&mut permissions).await,
            PermissionResolution {
                id: request.id,
                choice: PermissionChoice::Cancel,
                reason: if cancel {
                    PermissionReason::Cancelled
                } else {
                    PermissionReason::ProviderEnded
                },
                message: None,
            }
        );
        let events = take_events(&mut run).await;
        assert!(permissions.recv().await.is_none());
        assert!(
            run.control
                .resolve_permission(request.id, PermissionChoice::AllowOnce)
                .await
                .is_err()
        );
        if cancel {
            assert_eq!(events, [ProviderEvent::Cancelled]);
        } else {
            assert!(
                matches!(&events[..], [ProviderEvent::Failed { message }] if message.contains("before its deadline"))
            );
        }
        let input = frames(tmp.path());
        let replies: Vec<_> = input[2..]
            .iter()
            .filter(|frame| frame["type"] == "control_response")
            .collect();
        // The cancelled child may be killed before it can read its queued denial.
        assert!(replies.len() <= usize::from(cancel));
        for reply in replies {
            assert_eq!(reply["response"]["request_id"], "pending");
            assert_eq!(reply["response"]["response"]["behavior"], "deny");
        }
    }
}
