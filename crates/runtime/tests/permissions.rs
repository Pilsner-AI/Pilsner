#![cfg(unix)]
use pilsner_providers::{LaunchRequest, Provider, ProviderError, ProviderEvent};
use pilsner_runtime::{
    AgentRuntime, PermissionChoice, PermissionEvent, PermissionListener, PermissionReason,
    RuntimeError, RuntimeEvent, SendBehavior,
};
use std::{path::PathBuf, time::Duration};
use tempfile::TempDir;
use tokio::{sync::mpsc, time::timeout};

#[tokio::test]
async fn durable_actor_resolves_permissions_without_changing_turn_event_contract() {
    let cwd = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../providers/tests/permissions_fixture.py");
    let mut request = LaunchRequest::new(Provider::Codex, cwd.path(), "");
    request.command = Some("/usr/bin/python3".into());
    request.args = vec![fixture.to_str().unwrap().into(), "codex".into()];
    request
        .env
        .insert("PILSNER_PERMISSION_FIXTURE".into(), "allow".into());
    request.timeout = Some(Duration::from_secs(4));
    let (durable_sink, mut durable_events) = mpsc::channel(16);
    let (permission_sink, mut permission_events) = mpsc::channel(4);
    let runtime = AgentRuntime::spawn_durable_with_permissions(
        request,
        durable_sink,
        PermissionListener::new(permission_sink, Duration::from_secs(2)),
    );
    let turn = runtime
        .send("synthetic prompt".to_owned(), SendBehavior::Queue)
        .await
        .unwrap();
    let approval = match timeout(Duration::from_secs(3), permission_events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PermissionEvent::Requested { request } => request,
        other => panic!("Expected permission request, got {other:?}"),
    };
    assert_eq!(runtime.snapshot().await.unwrap().active_turn, Some(turn));
    runtime
        .resolve_permission(approval.id, PermissionChoice::AllowOnce)
        .await
        .unwrap();
    match timeout(Duration::from_secs(3), permission_events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PermissionEvent::Resolved { resolution } => {
            assert_eq!(resolution.id, approval.id);
            assert_eq!(resolution.reason, PermissionReason::Explicit);
        }
        other => panic!("Expected permission resolution, got {other:?}"),
    }
    timeout(Duration::from_secs(3), async {
        loop {
            if let RuntimeEvent::Provider { id, event } = durable_events.recv().await.unwrap()
                && event.is_terminal()
            {
                assert_eq!((id, event), (turn, ProviderEvent::Completed));
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        runtime
            .resolve_permission(approval.id, PermissionChoice::AllowOnce)
            .await,
        Err(RuntimeError::Provider(ProviderError::UnknownPermission))
    ));
    runtime.shutdown().await.unwrap();
}
