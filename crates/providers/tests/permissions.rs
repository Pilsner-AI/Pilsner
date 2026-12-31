#![cfg(unix)]
use pilsner_providers::{
    LaunchRequest, PermissionChoice, PermissionDecision, PermissionEvent, PermissionKind,
    PermissionListener, PermissionReason, PermissionRequest, PermissionResolution, PermissionTool,
    Provider, ProviderError, ProviderEvent, ProviderRun, launch, launch_with_permissions,
};
use std::{path::PathBuf, time::Duration};
use tempfile::TempDir;
use tokio::{sync::mpsc, time::timeout};

fn request(cwd: &TempDir, provider: Provider, scenario: &str) -> LaunchRequest {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/permissions_fixture.py");
    let mut req = LaunchRequest::new(provider, cwd.path(), "synthetic prompt");
    req.command = Some("/usr/bin/python3".into());
    req.args = vec![script.to_str().unwrap().into(), provider.id().into()];
    req.env
        .insert("PILSNER_PERMISSION_FIXTURE".into(), scenario.into());
    req.timeout = Some(Duration::from_secs(5));
    req
}

async fn observe(
    cwd: &TempDir,
    provider: Provider,
    scenario: &str,
    wait: Duration,
) -> (ProviderRun, mpsc::Receiver<PermissionEvent>) {
    let (send, receive) = mpsc::channel(4);
    let run = launch_with_permissions(
        request(cwd, provider, scenario),
        PermissionListener::new(send, wait),
    )
    .await
    .unwrap();
    (run, receive)
}

async fn requested(rx: &mut mpsc::Receiver<PermissionEvent>) -> PermissionRequest {
    match timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PermissionEvent::Requested { request } => request,
        other => panic!("Expected permission request, got {other:?}"),
    }
}

async fn resolved(rx: &mut mpsc::Receiver<PermissionEvent>) -> PermissionResolution {
    match timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PermissionEvent::Resolved { resolution } => resolution,
        other => panic!("Expected resolution, got {other:?}"),
    }
}

async fn terminal(run: &mut ProviderRun) -> ProviderEvent {
    timeout(Duration::from_secs(4), async {
        while let Some(event) = run.events.recv().await {
            if event.is_terminal() {
                return event;
            }
        }
        panic!("terminal event missing")
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn codex_plan_review_is_private_scoped_and_single_use() {
    let cwd = TempDir::new().unwrap();
    for (scenario, planning, expect_review) in [
        ("plan-review-foreign", true, false),
        ("plan-review-valid", false, false),
        ("plan-review-valid", true, true),
    ] {
        let mut req = request(&cwd, Provider::Codex, scenario);
        req.model = Some("fixture-model".into());
        req.codex_plan_mode = Some(planning);
        let (send, mut decisions) = mpsc::channel(8);
        let mut run =
            launch_with_permissions(req, PermissionListener::new(send, Duration::from_secs(3)))
                .await
                .unwrap();
        if expect_review {
            let review = requested(&mut decisions).await;
            assert_eq!(review.kind, PermissionKind::Plan);
            assert_eq!(review.plan_text(), Some("private accepted scope"));
            assert!(
                !serde_json::to_string(&review)
                    .unwrap()
                    .contains("private accepted scope")
            );
            assert!(matches!(
                run.control
                    .resolve_permission(review.id, PermissionChoice::AllowOnce)
                    .await,
                Err(ProviderError::UnsupportedPermissionChoice)
            ));
            run.control
                .resolve_permission(review.id, PermissionChoice::Deny)
                .await
                .unwrap();
            assert_eq!(
                resolved(&mut decisions).await.choice,
                PermissionChoice::Deny
            );
            assert!(matches!(
                run.control
                    .resolve_permission(review.id, PermissionChoice::Deny)
                    .await,
                Err(ProviderError::UnknownPermission | ProviderError::Closed)
            ));
        }
        let result = timeout(Duration::from_secs(4), async {
            loop {
                let event = run.events.recv().await.unwrap();
                assert!(!serde_json::to_string(&event).unwrap().contains("plan-id"));
                if event.is_terminal() {
                    break event;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(result, ProviderEvent::Completed);
        assert!(decisions.try_recv().is_err());
    }
}

#[tokio::test]
async fn codex_allows_only_once_and_file_approval_uses_decline() {
    let cwd = TempDir::new().unwrap();
    for (scenario, kind, choice, name) in [
        (
            "allow",
            PermissionKind::Command,
            PermissionChoice::AllowOnce,
            "CodexBash",
        ),
        (
            "file",
            PermissionKind::FileChange,
            PermissionChoice::Deny,
            "CodexFileChange",
        ),
    ] {
        let (mut run, mut events) =
            observe(&cwd, Provider::Codex, scenario, Duration::from_secs(2)).await;
        let req = requested(&mut events).await;
        assert_eq!(req.kind, kind);
        assert_eq!(req.tool(), Some(&PermissionTool::Native(name.into())));
        let mut wire = serde_json::to_value(&req).unwrap();
        assert!(!wire.to_string().contains(name));
        assert!(!wire.to_string().contains("untrusted-fixture"));
        wire["tool"] = serde_json::json!({"Native":"Injected"});
        let round_trip: PermissionRequest = serde_json::from_value(wire).unwrap();
        assert_eq!(round_trip.tool(), None);
        assert_eq!(req.id, req.id.to_string().parse().unwrap());
        assert!(req.detail.is_some());
        assert!(req.choices.contains(&PermissionChoice::AllowOnce));
        run.control
            .resolve_permission(req.id, choice)
            .await
            .unwrap();
        assert_eq!(
            resolved(&mut events).await,
            PermissionResolution {
                id: req.id,
                choice,
                reason: PermissionReason::Explicit,
                message: None,
            }
        );
        assert!(matches!(
            run.control.resolve_permission(req.id, choice).await,
            Err(ProviderError::UnknownPermission | ProviderError::Closed)
        ));
        assert_eq!(terminal(&mut run).await, ProviderEvent::Completed);
    }
}

#[tokio::test]
async fn codex_ambiguous_or_expanded_approvals_keep_only_manual_choices() {
    let cwd = TempDir::new().unwrap();
    for scenario in [
        "network-only",
        "command-with-network",
        "command-with-expansion",
        "missing-command",
        "malformed-command",
        "missing-turn",
        "file-no-start",
        "file-malformed-patch",
        "file-wrong-item",
        "file-wrong-turn",
        "file-completed",
        "file-malformed-callback",
        "file-grant-root",
    ] {
        let (mut run, mut events) =
            observe(&cwd, Provider::Codex, scenario, Duration::from_secs(2)).await;
        let req = requested(&mut events).await;
        assert_eq!(req.tool(), None, "{scenario}");
        assert!(
            req.choices.contains(&PermissionChoice::AllowOnce),
            "{scenario}"
        );
        let choice = if scenario == "network-only" {
            PermissionChoice::AllowOnce
        } else {
            PermissionChoice::Deny
        };
        run.control
            .resolve_permission(req.id, choice)
            .await
            .unwrap();
        assert_eq!(resolved(&mut events).await.choice, choice, "{scenario}");
        assert_eq!(
            terminal(&mut run).await,
            ProviderEvent::Completed,
            "{scenario}"
        );
    }
}

#[tokio::test]
async fn codex_user_questions_have_no_policy_identity() {
    let cwd = TempDir::new().unwrap();
    for scenario in ["question", "protected"] {
        let (mut run, mut events) =
            observe(&cwd, Provider::Codex, scenario, Duration::from_secs(2)).await;
        let req = requested(&mut events).await;
        assert_eq!(req.tool(), None);
        assert!(req.questions.is_some());
        assert_eq!(req.accepts_input, scenario == "question");
        let wire = serde_json::to_string(&req).unwrap();
        assert!(!wire.contains("fixture-question"));
        assert!(!wire.contains("untrusted-fixture"));
        run.control
            .resolve_permission(req.id, PermissionChoice::Deny)
            .await
            .unwrap();
        assert_eq!(resolved(&mut events).await.choice, PermissionChoice::Deny);
        assert_eq!(terminal(&mut run).await, ProviderEvent::Completed);
    }
}

#[tokio::test]
async fn acp_uses_actual_ephemeral_option_and_never_escalates_to_allow_always() {
    let cwd = TempDir::new().unwrap();
    for (scenario, choice) in [
        ("allow", PermissionChoice::AllowOnce),
        ("cancel", PermissionChoice::Cancel),
        ("no-once", PermissionChoice::Deny),
    ] {
        let (mut run, mut events) =
            observe(&cwd, Provider::Acp, scenario, Duration::from_secs(2)).await;
        let req = requested(&mut events).await;
        assert_eq!(req.title, "Fixture tool");
        assert_eq!(req.tool(), None);
        assert!(!req.accepts_input && !req.accepts_message);
        if scenario == "allow" {
            for decision in [
                PermissionDecision::new(
                    PermissionChoice::AllowOnce,
                    Some(serde_json::json!({})),
                    None,
                )
                .unwrap(),
                PermissionDecision::new(PermissionChoice::Deny, None, Some("fixture note".into()))
                    .unwrap(),
            ] {
                assert!(matches!(
                    run.control.resolve_permission(req.id, decision).await,
                    Err(ProviderError::UnsupportedPermissionOptions)
                ));
            }
        }
        if scenario == "no-once" {
            assert!(!req.choices.contains(&PermissionChoice::AllowOnce));
            assert!(matches!(
                run.control
                    .resolve_permission(req.id, PermissionChoice::AllowOnce)
                    .await,
                Err(ProviderError::UnsupportedPermissionChoice)
            ));
        }
        run.control
            .resolve_permission(req.id, choice)
            .await
            .unwrap();
        assert_eq!(resolved(&mut events).await.choice, choice);
        assert_eq!(terminal(&mut run).await, ProviderEvent::Completed);
    }
}

#[tokio::test]
async fn acp_open_question_rejects_steer_without_losing_the_question() {
    let cwd = TempDir::new().unwrap();
    let (mut run, mut events) = observe(&cwd, Provider::Acp, "allow", Duration::from_secs(2)).await;
    let question = requested(&mut events).await;
    assert!(matches!(
        run.control.steer("must not be sent".into()).await,
        Err(ProviderError::Unsupported("steering"))
    ));
    run.control
        .resolve_permission(question.id, PermissionChoice::AllowOnce)
        .await
        .unwrap();
    assert_eq!(
        resolved(&mut events).await.choice,
        PermissionChoice::AllowOnce
    );
    assert_eq!(terminal(&mut run).await, ProviderEvent::Completed);
}

#[tokio::test]
async fn timeout_duplicate_drop_stop_and_provider_exit_settle_fail_closed() {
    let cwd = TempDir::new().unwrap();
    for (scenario, reason) in [
        ("duplicate", PermissionReason::Timeout),
        ("stop", PermissionReason::Cancelled),
        ("exited", PermissionReason::ProviderEnded),
    ] {
        let wait = if scenario == "duplicate" {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(2)
        };
        let (mut run, mut events) = observe(&cwd, Provider::Codex, scenario, wait).await;
        let req = requested(&mut events).await;
        if scenario == "stop" {
            run.control.cancel().await.unwrap();
        }
        let decision = resolved(&mut events).await;
        assert_eq!(decision.id, req.id);
        assert_eq!(decision.reason, reason);
        assert_eq!(
            decision.choice,
            if scenario == "duplicate" {
                PermissionChoice::Deny
            } else {
                PermissionChoice::Cancel
            }
        );
        let last = terminal(&mut run).await;
        assert!(match scenario {
            "duplicate" => last == ProviderEvent::Completed,
            "stop" => last == ProviderEvent::Cancelled,
            _ => matches!(last, ProviderEvent::Failed { .. }),
        });
    }
    let (mut run, mut events) =
        observe(&cwd, Provider::Codex, "dropped", Duration::from_secs(30)).await;
    let _ = requested(&mut events).await;
    drop(events);
    assert_eq!(terminal(&mut run).await, ProviderEvent::Completed);
}

#[tokio::test]
async fn absent_listener_full_listener_and_wrong_session_never_allow() {
    let cwd = TempDir::new().unwrap();
    let mut run = launch(request(&cwd, Provider::Codex, "absent"))
        .await
        .unwrap();
    assert_eq!(terminal(&mut run).await, ProviderEvent::Completed);
    let (send, mut events) = mpsc::channel(1);
    let mut run = launch_with_permissions(
        request(&cwd, Provider::Codex, "full"),
        PermissionListener::new(send, Duration::from_secs(30)),
    )
    .await
    .unwrap();
    assert_eq!(terminal(&mut run).await, ProviderEvent::Completed);
    assert!(events.try_recv().is_err());
    let (mut run, mut events) = observe(
        &cwd,
        Provider::Codex,
        "wrong-thread",
        Duration::from_secs(30),
    )
    .await;
    assert_eq!(terminal(&mut run).await, ProviderEvent::Completed);
    assert!(events.try_recv().is_err());
}
