#![cfg(unix)]

use pilsner_providers::{LaunchRequest, Provider, ProviderError, ProviderEvent, launch};
use std::{path::Path, time::Duration};

fn request(cwd: &Path, mode: &str) -> LaunchRequest {
    let mut request = LaunchRequest::new(Provider::Codex, cwd, "ordinary user prompt");
    request.command = Some("python3".into());
    request.args = vec![
        "-B".into(),
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/codex_instructions_fixture.py"
        )
        .into(),
    ];
    request
        .env
        .insert("INSTRUCTION_FIXTURE_MODE".into(), mode.into());
    request.model = Some("model".into());
    request.codex_plan_mode = Some(true);
    request.codex_service_tier = Some("priority".into());
    request.timeout = Some(Duration::from_secs(5));
    request.system_prompt = match mode {
        "ordinary" | "schema" => None,
        "blank" => Some("  \n  ".into()),
        _ => Some("  extra text \n".into()),
    };
    if mode == "resume" {
        request.session_id = Some("session".into());
    }
    request
}

async fn outcome(mode: &str) -> (Vec<ProviderEvent>, ProviderEvent) {
    let dir = tempfile::tempdir().unwrap();
    let request = request(dir.path(), mode);
    assert!(!format!("{request:?}").contains("extra text"));
    let mut run = launch(request).await.unwrap();
    let mut events = Vec::new();
    loop {
        let event = run.events.recv().await.unwrap();
        let debug = format!("{event:?}");
        for secret in [
            "extra text",
            "configured text",
            "unrelated config",
            "stderr only",
        ] {
            assert!(!debug.contains(secret), "private data leaked in {mode}");
        }
        if event.is_terminal() {
            return (events, event);
        }
        events.push(event);
    }
}

#[tokio::test]
async fn composes_instructions_on_start_and_resume_and_skips_config_for_ordinary_launches() {
    for mode in ["start", "resume", "ordinary", "blank"] {
        let (events, terminal) = outcome(mode).await;
        assert!(events.contains(&ProviderEvent::SessionStarted {
            session_id: "session".into()
        }));
        assert_eq!(terminal, ProviderEvent::Completed, "{mode}");
    }
}

#[tokio::test]
async fn rejects_bad_config_or_thread_reply_without_exposing_provider_diagnostics() {
    for (mode, failure) in [
        ("lookup-error", "read resolved Codex configuration"),
        ("malformed", "read resolved Codex configuration"),
        ("thread-error", "rejected the thread request"),
    ] {
        let (events, terminal) = outcome(mode).await;
        assert!(events.is_empty(), "{mode}");
        assert!(
            matches!(terminal, ProviderEvent::Failed { ref message } if message.contains(failure)),
            "{mode}: {terminal:?}"
        );
    }
}

#[tokio::test]
async fn failed_turn_events_do_not_echo_instruction_diagnostics() {
    let (events, terminal) = outcome("turn-error").await;
    assert_eq!(
        events,
        [ProviderEvent::SessionStarted {
            session_id: "session".into()
        }]
    );
    assert_eq!(
        terminal,
        ProviderEvent::Failed {
            message: "Codex turn did not complete".into()
        }
    );
}

#[tokio::test]
async fn rejects_unsupported_adapters_and_invalid_instruction_text_before_spawn() {
    for provider in Provider::ALL
        .into_iter()
        .filter(|provider| *provider != Provider::Codex)
    {
        let mut request = LaunchRequest::new(provider, ".", "ordinary user prompt");
        request.command = Some("must-not-spawn".into());
        request.system_prompt = Some("custom".into());
        assert!(matches!(
            launch(request).await,
            Err(ProviderError::Unsupported("custom system instructions"))
        ));
    }
    for invalid in ["bad\0text".into(), "a".repeat(32 * 1024 + 1)] {
        let mut request = LaunchRequest::new(Provider::Codex, ".", "ordinary user prompt");
        request.command = Some("must-not-spawn".into());
        request.system_prompt = Some(invalid);
        assert!(
            matches!(launch(request).await, Err(ProviderError::Protocol(ref reason)) if reason == "Invalid custom system instructions")
        );
    }
}

#[tokio::test]
async fn forwards_native_schema_without_polluting_ordinary_turns() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    for mode in ["schema", "ordinary"] {
        let mut request = request(dir.path(), mode);
        if mode == "schema" {
            request.output_schema = Some(json!({
                "type":"object",
                "description":"schema is private",
                "properties":{
                    "items":{"type":"array","items":{"type":"object","properties":{"name":{"type":"string"}}}},
                    "ok":{"type":"boolean"}
                },
                "required":["ok"]
            }));
            assert!(!format!("{request:?}").contains("schema is private"));
        }
        let mut run = launch(request).await.unwrap();
        loop {
            let event = run
                .events
                .recv()
                .await
                .expect("provider ended without a terminal event");
            if event.is_terminal() {
                assert_eq!(event, ProviderEvent::Completed, "{mode}");
                break;
            }
        }
    }
}

#[tokio::test]
async fn rejects_invalid_native_schemas_before_spawn() {
    use serde_json::json;
    for schema in [
        json!([]),
        json!({"type":"array","items":{"type":"object"}}),
        json!({"type":"object","additionalProperties":true}),
        json!({"type":"object","properties":{"broken":12}}),
        json!({"type":"object","properties":{"remote":{"$ref":"https://example.invalid/schema"}}}),
        json!({"type":"object","description":"x".repeat(64 * 1024)}),
    ] {
        let mut request = LaunchRequest::new(Provider::Codex, ".", "unused");
        request.command = Some("must-not-spawn".into());
        request.output_schema = Some(schema);
        assert!(matches!(
            launch(request).await,
            Err(ProviderError::Protocol(_))
        ));
    }
    let mut request = LaunchRequest::new(Provider::Claude, ".", "unused");
    request.command = Some("must-not-spawn".into());
    request.output_schema = Some(json!({"type":"object"}));
    assert!(matches!(
        launch(request).await,
        Err(ProviderError::Unsupported("native output schemas"))
    ));
}
