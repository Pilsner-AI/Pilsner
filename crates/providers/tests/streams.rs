#![cfg(unix)]

use pilsner_providers::{LaunchRequest, Provider, ProviderEvent, UsageScope, discover, launch};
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
async fn native_usage_keeps_snapshots_and_context_separate() {
    let cwd = TempDir::new().unwrap();
    for provider in [Provider::Codex, Provider::Claude] {
        let mut request = request(
            provider,
            cwd.path(),
            if provider == Provider::Codex {
                "usage"
            } else {
                "hello"
            },
        );
        if provider == Provider::Claude {
            request.session_id = Some("existing".into());
            request.env.insert("FIXTURE_USAGE".into(), "claude".into());
        }
        let mut run = launch(request).await.unwrap();
        let mut samples = Vec::new();
        let mut raw = 0;
        while let Some(event) = timeout(Duration::from_secs(6), run.events.recv())
            .await
            .unwrap()
        {
            if let Some(usage) = event.usage() {
                samples.push(usage);
            }
            if let ProviderEvent::Native { kind, .. } = &event
                && matches!(kind.as_str(), "thread/tokenUsage/updated" | "result")
            {
                raw += 1;
            }
            if event.is_terminal() {
                assert_eq!(event, ProviderEvent::Completed);
                break;
            }
        }
        assert_eq!(samples[0].context_window_max_tokens, Some(200000));
        if provider == Provider::Codex {
            assert_eq!(raw, 4); // duplicate and stale-turn raw frames are still forwarded
            assert_eq!(samples.len(), 2);
            let first = &samples[0];
            assert_eq!(first.total_scope, UsageScope::Thread);
            assert_eq!(first.turn_id.as_deref(), Some("t1"));
            assert_eq!(first.context_window_used_tokens, Some(100));
            assert_eq!(
                first.last.as_ref().unwrap().reasoning_output_tokens,
                Some(5)
            );
            assert_eq!(first.total.as_ref().unwrap().total_tokens, Some(1200));
            assert_eq!(samples[1].total.as_ref().unwrap().total_tokens, Some(1300));
            assert_eq!(samples[1].context_window_used_tokens, Some(30));
            assert!(samples[1].last.as_ref().unwrap().input_tokens.is_none());
        } else {
            assert_eq!(raw, 1);
            assert_eq!(samples.len(), 1);
            let result = &samples[0];
            assert_eq!(result.total_scope, UsageScope::Run);
            assert_eq!(result.context_window_used_tokens, Some(57));
            assert_eq!(result.total.as_ref().unwrap().total_tokens, Some(690));
            assert_eq!(result.total_cost_usd, Some(0.05));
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

#[tokio::test]
async fn native_pi_stats_and_opencode_steps_have_distinct_usage_scopes() {
    let cwd = TempDir::new().unwrap();
    for provider in [Provider::Pi, Provider::Omp, Provider::OpenCode] {
        let mut request = request(provider, cwd.path(), "hello");
        request
            .env
            .insert("FIXTURE_USAGE".into(), provider.id().into());
        let mut run = launch(request).await.unwrap();
        let mut samples = Vec::new();
        while let Some(event) = timeout(Duration::from_secs(6), run.events.recv())
            .await
            .unwrap()
        {
            if let Some(usage) = event.usage() {
                samples.push(usage);
            }
            if event.is_terminal() {
                assert_eq!(event, ProviderEvent::Completed);
                break;
            }
        }
        if provider == Provider::OpenCode {
            assert_eq!(samples.len(), 2);
            assert_eq!(samples[0].context_window_used_tokens, Some(76));
            assert_eq!(samples[1].last.as_ref().unwrap().input_tokens, Some(7));
            assert_eq!(samples[1].total_cost_usd, Some(0.03));
            assert_eq!(samples[1].total_scope, UsageScope::Run);
            assert!(samples[1].total.is_none());
        } else {
            assert_eq!(samples.len(), 1);
            assert_eq!(samples[0].total_scope, UsageScope::Thread);
            assert_eq!(samples[0].last.as_ref().unwrap().total_tokens, Some(155));
            if provider == Provider::Pi {
                assert_eq!(samples[0].total.as_ref().unwrap().total_tokens, Some(540));
                assert_eq!(samples[0].context_window_used_tokens, Some(77));
            } else {
                assert!(samples[0].total.is_none());
                assert_eq!(samples[0].context_window_used_tokens, Some(34));
            }
        }
    }
}

#[tokio::test]
async fn acp_applies_session_advertised_selections_before_sending_prompt() {
    let cwd = TempDir::new().unwrap();
    for scenario in [
        "modern",
        "legacy",
        "unsupported",
        "rejected",
        "did-not-apply",
    ] {
        let mut request = request(Provider::Acp, cwd.path(), "hello");
        request
            .env
            .insert("ACP_SELECTION_FIXTURE".into(), scenario.into());
        request.model = Some(
            if scenario == "unsupported" {
                "unlisted"
            } else {
                "new"
            }
            .into(),
        );
        request.acp_mode = Some("plan".into());
        request.thinking_option_id = (scenario != "legacy").then(|| "high".into());
        let mut run = launch(request).await.unwrap();
        let mut text = String::new();
        let terminal = loop {
            let event = timeout(Duration::from_secs(5), run.events.recv())
                .await
                .unwrap()
                .unwrap();
            match event {
                ProviderEvent::TextDelta { text: value } => text.push_str(&value),
                event if event.is_terminal() => break event,
                _ => (),
            }
        };
        match scenario {
            "modern" | "legacy" => {
                assert_eq!(terminal, ProviderEvent::Completed);
                assert_eq!(text, "selected");
            }
            _ => {
                let expected = match scenario {
                    "unsupported" => "does not support ACP model",
                    "rejected" => "Selection rejected",
                    _ => "did not apply ACP mode",
                };
                assert!(
                    matches!(terminal, ProviderEvent::Failed { message } if message.contains(expected))
                );
                assert!(text.is_empty());
            }
        }
    }
}

#[tokio::test]
async fn shared_thinking_preference_reaches_native_transport_or_fails_without_prompt() {
    let cwd = TempDir::new().unwrap();
    for (provider, scenario) in [
        (Provider::Codex, "set"),
        (Provider::Claude, "set"),
        (Provider::Pi, "set"),
        (Provider::Omp, "set"),
        (Provider::Omp, "clamped"),
    ] {
        let mut request = request(provider, cwd.path(), "hello");
        if provider == Provider::Claude {
            request.session_id = Some("existing".into());
        }
        request.thinking_option_id = Some("high".into());
        request
            .env
            .insert("THINKING_FIXTURE".into(), scenario.into());
        let mut run = launch(request).await.unwrap();
        let mut text = String::new();
        let terminal = loop {
            match timeout(Duration::from_secs(5), run.events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                ProviderEvent::TextDelta { text: chunk } => text.push_str(&chunk),
                event if event.is_terminal() => break event,
                _ => (),
            }
        };
        if scenario == "clamped" {
            assert!(
                matches!(terminal,ProviderEvent::Failed{message} if message.contains("did not apply"))
            );
            assert!(text.is_empty());
        } else {
            assert_eq!(terminal, ProviderEvent::Completed);
            assert_eq!(text, "hello");
        }
    }
    for (provider, value) in [
        (Provider::OpenCode, "high"),
        (Provider::Claude, "off"),
        (Provider::Pi, "auto"),
    ] {
        let mut request = request(provider, cwd.path(), "hello");
        request.command = Some("nonexistent-thinking-fixture".into());
        request.thinking_option_id = Some(value.into());
        assert!(matches!(
            launch(request).await,
            Err(pilsner_providers::ProviderError::Unsupported(_))
        ));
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
