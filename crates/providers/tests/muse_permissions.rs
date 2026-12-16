#![cfg(unix)]

use pilsner_providers::{
    LaunchRequest, PermissionChoice, PermissionEvent, PermissionListener, PermissionReason,
    Provider, ProviderEvent, launch, launch_with_permissions,
};
use std::{path::Path, time::Duration};
use tokio::{sync::mpsc, time::timeout};

fn request(cwd: &Path, mode: &str) -> LaunchRequest {
    let mut request = LaunchRequest::new(Provider::Muse, cwd, "fixture");
    request.command = Some("python3".into());
    request.args = vec![concat!(env!("CARGO_MANIFEST_DIR"), "/tests/muse_permissions.py").into()];
    request
        .env
        .insert("MUSE_PERMIT_FIXTURE".into(), mode.into());
    request.timeout = Some(Duration::from_secs(5));
    request
}

#[tokio::test]
async fn muse_confirms_explicit_timeout_and_cancel_decisions() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().canonicalize().unwrap();
    for (mode, choice, reason) in [
        (
            "allow",
            PermissionChoice::AllowOnce,
            PermissionReason::Explicit,
        ),
        ("deny", PermissionChoice::Deny, PermissionReason::Explicit),
        ("timeout", PermissionChoice::Deny, PermissionReason::Timeout),
        (
            "cancel",
            PermissionChoice::Cancel,
            PermissionReason::Cancelled,
        ),
        (
            "stages",
            PermissionChoice::AllowOnce,
            PermissionReason::Explicit,
        ),
    ] {
        timeout(Duration::from_secs(8), async {
            let (tx, mut rx) = mpsc::channel(8);
            let wait = if mode == "timeout" {
                Duration::from_millis(100)
            } else {
                Duration::from_secs(4)
            };
            let mut run =
                launch_with_permissions(request(&cwd, mode), PermissionListener::new(tx, wait))
                    .await
                    .unwrap();
            let Some(PermissionEvent::Requested { request }) = rx.recv().await else {
                panic!("{mode}");
            };
            assert_eq!(request.provider, Provider::Muse);
            assert_eq!(request.detail.as_deref(), Some("Tool: fixture_tool"));
            assert!(!request.accepts_message && !request.accepts_input);
            if mode == "cancel" {
                run.control.cancel().await.unwrap();
            } else if mode != "timeout" {
                run.control
                    .resolve_permission(request.id, choice)
                    .await
                    .unwrap();
                assert!(
                    run.control
                        .resolve_permission(request.id, choice)
                        .await
                        .is_err()
                );
            }
            let mut resolution = None;
            let mut second = None;
            while resolution.is_none() || mode == "stages" && second.is_none() {
                match rx.recv().await.unwrap() {
                    PermissionEvent::Resolved { resolution: value } => resolution = Some(value),
                    PermissionEvent::Requested { request } => second = Some(request.id),
                }
            }
            let resolution = resolution.unwrap();
            assert_eq!(
                (resolution.id, resolution.choice, resolution.reason),
                (request.id, choice, reason)
            );
            if let Some(id) = second {
                assert_ne!(id, request.id);
                run.control
                    .resolve_permission(id, PermissionChoice::Deny)
                    .await
                    .unwrap();
            }
            assert!(matches!(
                run.events.recv().await,
                Some(ProviderEvent::SessionStarted { .. })
            ));
            assert_eq!(
                run.events.recv().await,
                Some(if mode == "cancel" {
                    ProviderEvent::Cancelled
                } else {
                    ProviderEvent::Completed
                })
            );
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn muse_fails_closed_on_ambiguous_unavailable_child_or_rejected_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().canonicalize().unwrap();
    for mode in ["ambiguous", "unavailable", "subagent", "missing", "reject"] {
        let (tx, mut rx) = mpsc::channel(4);
        let mut run = if mode == "unavailable" {
            launch(request(&cwd, mode)).await.unwrap()
        } else {
            launch_with_permissions(
                request(&cwd, mode),
                PermissionListener::new(tx, Duration::from_secs(4)),
            )
            .await
            .unwrap()
        };
        if mode == "reject" {
            let Some(PermissionEvent::Requested { request }) = rx.recv().await else {
                panic!("missing request");
            };
            assert!(
                run.control
                    .resolve_permission(request.id, PermissionChoice::AllowOnce)
                    .await
                    .is_err()
            );
        }
        let terminal = timeout(Duration::from_secs(6), async {
            while let Some(event) = run.events.recv().await {
                if event.is_terminal() {
                    return event;
                }
            }
            panic!("provider did not settle");
        })
        .await
        .unwrap();
        assert!(
            matches!(terminal, ProviderEvent::Failed { message } if !message.contains("fixture-private")),
            "{mode}"
        );
        if mode != "reject" {
            assert!(rx.try_recv().is_err());
        }
    }
}
