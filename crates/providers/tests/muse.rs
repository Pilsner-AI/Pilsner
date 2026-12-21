#![cfg(unix)]

use pilsner_providers::{
    LaunchRequest, Provider, ProviderError, ProviderEvent, UsageScope, launch,
};
use serde_json::json;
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

#[tokio::test]
async fn muse_merges_usage_and_emits_only_stable_tool_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().canonicalize().unwrap();
    let mut run = launch(request(&cwd, "events")).await.unwrap();
    let events = timeout(Duration::from_secs(6), async {
        let mut events = Vec::new();
        while let Some(event) = run.events.recv().await {
            events.push(event);
        }
        events
    })
    .await
    .unwrap();
    assert_eq!(events.last(), Some(&ProviderEvent::Completed));
    assert_eq!(events.len(), 10);
    let usage: Vec<_> = events.iter().filter_map(ProviderEvent::usage).collect();
    assert_eq!(usage.len(), 4);
    for sample in &usage {
        assert_eq!(sample.provider, Provider::Muse);
        assert_eq!(sample.session_id.as_deref(), Some("fixture-session"));
        assert_eq!(sample.turn_id.as_deref(), Some("fixture-turn"));
        assert_eq!(sample.total_scope, UsageScope::Thread);
    }
    assert_eq!(usage[0].context_window_used_tokens, Some(12));
    assert_eq!(usage[0].context_window_max_tokens, Some(200));
    assert_eq!(usage[0].total, None);
    assert_eq!(usage[1].context_window_used_tokens, Some(12));
    assert_eq!(usage[1].context_window_max_tokens, Some(200));
    assert_eq!(usage[1].total_cost_usd, Some(0.021));
    let total = usage[1].total.as_ref().unwrap();
    assert_eq!(
        (total.input_tokens, total.output_tokens, total.total_tokens),
        (Some(30), Some(7), Some(37))
    );
    assert_eq!(total.cached_input_tokens, Some(14));
    let last = usage[1].last.as_ref().unwrap();
    assert_eq!(
        (last.input_tokens, last.output_tokens, last.total_tokens),
        (Some(10), Some(2), Some(12))
    );
    assert_eq!(last.cached_input_tokens, Some(4));
    assert_eq!(last.cache_write_input_tokens, Some(3));
    assert_eq!(last.reasoning_output_tokens, Some(1));
    assert_eq!(usage[2].total.as_ref().unwrap().total_tokens, Some(49));
    assert_eq!(usage[2].total_cost_usd, None);
    assert_eq!(usage[3].total, usage[2].total);
    assert_eq!(usage[3].context_window_used_tokens, Some(8));
    assert_eq!(usage[3].context_window_max_tokens, None);

    let tools: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::Native { kind, payload } if kind == "muse_tool_call" => {
                Some(payload.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        tools,
        [
            json!({"callId":"call-1","name":"file_reader","status":"running"}),
            json!({"callId":"call-1","name":"file_reader","status":"completed"}),
            json!({"callId":"tool-b","name":"file_reader","status":"failed"}),
            json!({"callId":"tool-c","name":"Tool","status":"canceled"}),
        ]
    );
}

#[tokio::test]
async fn muse_streams_reasoning_summary_suffixes_for_the_current_turn() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().canonicalize().unwrap();
    let mut run = launch(request(&cwd, "reasoning")).await.unwrap();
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
                session_id: "fixture-session".into(),
            },
            ProviderEvent::ReasoningDelta {
                text: "Plan".into()
            },
            ProviderEvent::ReasoningDelta { text: " A".into() },
            ProviderEvent::ReasoningDelta {
                text: "\nCheck".into()
            },
            ProviderEvent::ReasoningDelta {
                text: " done\nLast".into()
            },
            ProviderEvent::ReasoningDelta {
                text: "Snapshot only".into()
            },
            ProviderEvent::TextDelta {
                text: "Answer".into()
            },
            ProviderEvent::Completed,
        ]
    );
}

#[tokio::test]
async fn muse_refuses_invalid_reasoning_without_exposing_replacement_text() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().canonicalize().unwrap();
    for (mode, reason) in [
        ("reasoning-divergent", "disagrees with its streamed text"),
        ("reasoning-overflow", "arrived out of order"),
    ] {
        let mut run = launch(request(&cwd, mode)).await.unwrap();
        timeout(Duration::from_secs(6), async {
            assert!(matches!(
                run.events.recv().await,
                Some(ProviderEvent::SessionStarted { .. })
            ));
            assert_eq!(
                run.events.recv().await,
                Some(ProviderEvent::ReasoningDelta {
                    text: "Plan".into()
                })
            );
            assert!(matches!(
                run.events.recv().await,
                Some(ProviderEvent::Failed { message })
                    if message.contains(reason) && !message.contains("fixture-private")
            ));
            assert_eq!(run.events.recv().await, None);
        })
        .await
        .unwrap();
    }
}
