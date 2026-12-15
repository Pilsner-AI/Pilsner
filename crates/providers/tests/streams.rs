#![cfg(unix)]

use pilsner_providers::{LaunchRequest, Provider, ProviderEvent, discover, launch};
use std::{path::Path, time::Duration};
use tempfile::TempDir;
use tokio::time::timeout;

fn request(provider: Provider, cwd: &Path, prompt: &str) -> LaunchRequest {
    let mut request = LaunchRequest::new(provider, cwd, prompt);
    request.command = Some("python3".into());
    request.args = vec![
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/provider_fixture.py").into(),
        provider.id().into(),
    ];
    request.timeout = Some(Duration::from_secs(4));
    request
}

#[tokio::test]
async fn every_adapter_streams_a_turn_and_exposes_the_native_handle() {
    let cwd = TempDir::new().unwrap();
    for (provider, expected_id) in [
        (Provider::Codex, "synthetic-thread"),
        (Provider::Claude, "existing"),
        (Provider::Acp, "existing"),
        (Provider::Pi, "/test/transcript.jsonl"),
        (Provider::Omp, "/test/transcript.jsonl"),
        (Provider::OpenCode, "oc123"),
    ] {
        let mut request = request(provider, cwd.path(), "hello");
        if matches!(provider, Provider::Claude | Provider::Acp) {
            request.session_id = Some("existing".into());
        }
        if provider == Provider::Acp {
            request.model = Some("one".into());
        }
        let mut run = launch(request).await.unwrap();
        let mut text = String::new();
        let mut session = None;
        while let Some(event) = timeout(Duration::from_secs(6), run.events.recv())
            .await
            .unwrap()
        {
            match event {
                ProviderEvent::SessionStarted { session_id } => session = Some(session_id),
                ProviderEvent::TextDelta { text: delta } => text.push_str(&delta),
                ProviderEvent::Completed => break,
                unexpected if unexpected.is_terminal() => panic!("{provider:?}: {unexpected:?}"),
                _ => {}
            }
        }
        assert_eq!(session.as_deref(), Some(expected_id), "{provider:?}");
        assert_eq!(text, "hello", "{provider:?}");
        assert!(run.events.recv().await.is_none());
    }
}

#[tokio::test]
async fn native_steer_and_cancel_use_the_captured_turn_and_resume_ids() {
    let cwd = TempDir::new().unwrap();
    for steer in [true, false] {
        let mut request = request(Provider::Codex, cwd.path(), "hold");
        request.session_id = Some("synthetic-thread".into());
        let mut run = launch(request).await.unwrap();
        loop {
            match run.events.recv().await.unwrap() {
                ProviderEvent::TextDelta { text } => {
                    assert_eq!(text, "hold");
                    break;
                }
                event if event.is_terminal() => panic!("{event:?}"),
                _ => {}
            }
        }
        if steer {
            run.control.steer("steer".into()).await.unwrap();
        } else {
            run.control.cancel().await.unwrap();
        }
        loop {
            let event = run.events.recv().await.unwrap();
            if event.is_terminal() {
                assert_eq!(
                    event,
                    if steer {
                        ProviderEvent::Completed
                    } else {
                        ProviderEvent::Cancelled
                    }
                );
                break;
            }
        }
    }
}

#[tokio::test]
async fn deadline_reports_failure_and_bounded_stderr_is_diagnostic() {
    let cwd = TempDir::new().unwrap();
    let mut request = request(Provider::Codex, cwd.path(), "hang");
    request.timeout = Some(Duration::from_millis(300));
    let mut run = launch(request).await.unwrap();
    loop {
        let event = timeout(Duration::from_secs(3), run.events.recv())
            .await
            .unwrap()
            .unwrap();
        if let ProviderEvent::Failed { message } = event {
            assert!(message.contains("deadline"), "{message}");
            break;
        }
    }
}

#[test]
fn discovery_checks_files_and_executable_permissions_without_running_them() {
    use std::os::unix::fs::PermissionsExt;
    let cwd = TempDir::new().unwrap();
    let p = cwd.path().join("pi");
    std::fs::write(&p, "not run").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(cwd.path().join("codex"), "not executable").unwrap();
    let list = discover(cwd.path(), cwd.path().as_os_str());
    assert_eq!(
        list.iter()
            .find(|e| e.provider == Provider::Pi)
            .unwrap()
            .resolved,
        Some(p)
    );
    assert!(
        list.iter()
            .find(|e| e.provider == Provider::Codex)
            .unwrap()
            .resolved
            .is_none()
    );
}
