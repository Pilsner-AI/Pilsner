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

fn codex_request_log(cwd: &Path, request: &mut LaunchRequest) {
    request.env.insert(
        "CODEX_CONTROLS_LOG".into(),
        cwd.join("rpc.jsonl").to_string_lossy().into_owned(),
    );
}

fn codex_frames(cwd: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(cwd.join("rpc.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn opencode_v2_uses_a_private_turn_and_preserves_resume_and_prompt() {
    let dir = TempDir::new().unwrap();
    let mut request = request(Provider::OpenCode, dir.path(), "--fixture-prompt");
    request
        .env
        .insert("OPENCODE_VERSION_FIXTURE".into(), "opencode v2.7.0".into());
    request.session_id = Some("ses_saved".into());
    request.model = Some("fixture/plain".into());
    let mut run = launch(request.clone()).await.unwrap();
    let mut events = Vec::new();
    while let Some(event) = timeout(Duration::from_secs(5), run.events.recv())
        .await
        .unwrap()
    {
        events.push(event);
    }
    assert_eq!(events.last(), Some(&ProviderEvent::Completed));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TextDelta { text } if text == "v2 reply"))
    );

    let mut incomplete = request.clone();
    incomplete
        .env
        .insert("OPENCODE_INCOMPLETE_TEXT".into(), "1".into());
    let mut run = launch(incomplete).await.unwrap();
    let terminal = timeout(Duration::from_secs(5), async {
        loop {
            let event = run.events.recv().await.expect("terminal event");
            if event.is_terminal() {
                return event;
            }
        }
    })
    .await
    .unwrap();
    assert!(matches!(terminal, ProviderEvent::Failed { .. }));

    request.args.push("--server=http://127.0.0.1:1".into());
    assert!(matches!(
        launch(request).await,
        Err(pilsner_providers::ProviderError::Unsupported(
            "OpenCode turns with conflicting startup arguments"
        ))
    ));
}

#[tokio::test]
async fn opencode_v2_eof_requires_completion_of_the_latest_owned_work() {
    let dir = TempDir::new().unwrap();
    for sequence in [
        "new-step",
        "new-tool",
        "new-incomplete-text",
        "foreign-part",
        "tool-finish",
        "duplicate-finish",
        "new-success",
    ] {
        let mut request = request(Provider::OpenCode, dir.path(), "--fixture-prompt");
        request.session_id = Some("ses_saved".into());
        request.model = Some("fixture/plain".into());
        request
            .env
            .insert("OPENCODE_VERSION_FIXTURE".into(), "opencode v2.7.0".into());
        request
            .env
            .insert("OPENCODE_SEQUENCE".into(), sequence.into());
        let mut run = launch(request).await.unwrap();
        let terminal = timeout(Duration::from_secs(5), async {
            loop {
                let event = run.events.recv().await.expect("terminal event");
                if event.is_terminal() {
                    return event;
                }
            }
        })
        .await
        .unwrap();
        if sequence == "new-success" {
            assert_eq!(terminal, ProviderEvent::Completed);
        } else {
            assert!(
                matches!(terminal, ProviderEvent::Failed { .. }),
                "{sequence}: {terminal:?}"
            );
        }
    }
}

#[tokio::test]
async fn opencode_v2_applies_plan_only_to_the_standalone_turn() {
    let dir = TempDir::new().unwrap();
    let mut request = request(Provider::OpenCode, dir.path(), "--fixture-prompt");
    request.session_id = Some("ses_saved".into());
    request.model = Some("fixture/plain".into());
    request.retain_native_background = true;
    request.args.extend(["--agent".into(), "plan".into()]);
    request
        .env
        .insert("OPENCODE_VERSION_FIXTURE".into(), "opencode v2.7.0".into());
    request
        .env
        .insert("OPENCODE_EXPECT_MODE".into(), "plan".into());
    let mut run = launch(request).await.unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            let event = run.events.recv().await.expect("terminal event");
            if event.is_terminal() {
                assert_eq!(event, ProviderEvent::Completed);
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn opencode_does_not_start_a_turn_for_an_unrecognized_version() {
    let dir = TempDir::new().unwrap();
    let mut request = request(Provider::OpenCode, dir.path(), "must not run");
    request.env.insert(
        "OPENCODE_VERSION_FIXTURE".into(),
        "v2.7.0 wrapper banner".into(),
    );
    assert!(matches!(
        launch(request).await,
        Err(pilsner_providers::ProviderError::Unsupported(
            "the OpenCode CLI version for starting a turn"
        ))
    ));
}

#[tokio::test]
async fn opencode_running_question_cannot_receive_native_steering() {
    let dir = TempDir::new().unwrap();
    let mut request = request(Provider::OpenCode, dir.path(), "hello");
    request
        .env
        .insert("OPENCODE_OPEN_QUESTION_FIXTURE".into(), "1".into());
    let mut run = launch(request).await.unwrap();
    timeout(Duration::from_secs(3), async {
        loop {
            let event = run.events.recv().await.unwrap();
            if matches!(event, ProviderEvent::Native { ref kind, .. } if kind == "tool_use") {
                break;
            }
            assert!(!event.is_terminal(), "{event:?}");
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        run.control.steer("must not be sent".into()).await,
        Err(pilsner_providers::ProviderError::Unsupported("steering"))
    ));
    std::fs::write(dir.path().join("finish-question"), []).unwrap();
    timeout(Duration::from_secs(3), async {
        while let Some(event) = run.events.recv().await {
            if event.is_terminal() {
                assert_eq!(event, ProviderEvent::Completed);
                return;
            }
        }
        panic!("OpenCode fixture did not complete");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn opencode_checks_variants_before_running_and_omits_default_on_resume() {
    let dir = TempDir::new().unwrap();
    let prompt_log = dir.path().join("prompts");
    let probe_log = dir.path().join("probes");
    let mut base = request(Provider::OpenCode, dir.path(), "--fixture-prompt");
    base.args.push("run-wrapper".into());
    base.opencode_model_probe_args = Some(vec![
        base.args[0].clone(),
        base.args[1].clone(),
        "inventory-wrapper".into(),
    ]);
    base.model = Some("fixture/with-variant".into());
    base.env
        .insert("OPENCODE_VARIANT_FIXTURE".into(), "yes".into());
    for (variant, resumed) in [
        (Some("custom variant"), false),
        (Some("custom variant"), true),
        (Some("default"), true),
        (None, true),
    ] {
        let mut req = base.clone();
        req.session_id = resumed.then(|| "oc123".into());
        req.select_thinking(variant.map(str::to_owned)).unwrap();
        let mut run = launch(req).await.unwrap();
        loop {
            let event = timeout(Duration::from_secs(5), run.events.recv())
                .await
                .unwrap()
                .unwrap();
            if event.is_terminal() {
                assert_eq!(event, ProviderEvent::Completed);
                break;
            }
        }
    }
    assert_eq!(
        std::fs::read_to_string(&probe_log).unwrap(),
        "probe\nprobe\n"
    );
    assert_eq!(
        std::fs::read_to_string(&prompt_log).unwrap(),
        "explicit\nexplicit-resume\ndefault\ndefault\n"
    );
    let mut wrong = base.clone();
    wrong.model = Some("fixture/other".into());
    wrong
        .select_thinking(Some("custom variant".into()))
        .unwrap();
    assert!(matches!(
        launch(wrong).await,
        Err(pilsner_providers::ProviderError::Unsupported(_))
    ));
    assert_eq!(
        std::fs::read_to_string(&probe_log).unwrap(),
        "probe\nprobe\nprobe\n"
    );
    let mut stalled = base;
    stalled
        .select_thinking(Some("custom variant".into()))
        .unwrap();
    stalled
        .env
        .insert("OPENCODE_VARIANT_FIXTURE".into(), "stalled".into());
    stalled.timeout = Some(Duration::from_millis(200));
    assert!(matches!(
        launch(stalled).await,
        Err(pilsner_providers::ProviderError::Timeout)
    ));
    assert_eq!(
        std::fs::read_to_string(&prompt_log).unwrap(),
        "explicit\nexplicit-resume\ndefault\ndefault\n"
    );
}

#[tokio::test]
async fn prompt_images_reach_each_native_transport_and_refuse_unsupported_routes() {
    let image = pilsner_providers::PromptImage {
        data: "Zml4dHVyZQ==".into(),
        mime_type: "image/png".into(),
    };
    assert!(!format!("{image:?}").contains(&image.data));
    let inline = serde_json::json!({"type":"image","data":image.data,"mimeType":"image/png"});
    for provider in [
        Provider::Codex,
        Provider::Claude,
        Provider::Acp,
        Provider::Pi,
        Provider::Omp,
    ] {
        let temporary = TempDir::new().unwrap();
        let mut req = request(provider, temporary.path(), "hello");
        codex_request_log(temporary.path(), &mut req);
        req.images.push(image.clone());
        if matches!(provider, Provider::Claude | Provider::Acp) {
            req.session_id = Some("existing".into());
        }
        if provider == Provider::Acp {
            req.model = Some("one".into());
            req.env.insert("ACP_IMAGES".into(), "yes".into());
        }
        let mut run = launch(req).await.unwrap();
        let terminal = loop {
            let event = run.events.recv().await.unwrap();
            if event.is_terminal() {
                break event;
            }
        };
        assert_eq!(terminal, ProviderEvent::Completed, "{provider:?}");
        let frames = codex_frames(temporary.path());
        match provider {
            Provider::Codex => {
                let item = &frames.iter().find(|f| f["method"] == "turn/start").unwrap()["params"]
                    ["input"][1];
                assert_eq!(item["type"], "localImage");
                assert!(!Path::new(item["path"].as_str().unwrap()).exists());
            }
            Provider::Claude => assert_eq!(
                frames[0]["message"]["content"][1],
                serde_json::json!({
                    "type":"image","source":{"type":"base64","media_type":"image/png","data":image.data}
                })
            ),
            Provider::Acp => assert_eq!(
                frames
                    .iter()
                    .find(|f| f["method"] == "session/prompt")
                    .unwrap()["params"]["prompt"][1],
                inline
            ),
            Provider::Pi | Provider::Omp => assert_eq!(
                frames.iter().find(|f| f["type"] == "prompt").unwrap()["images"][0],
                inline
            ),
            _ => unreachable!(),
        };
    }
    let temporary = TempDir::new().unwrap();
    let mut req = request(Provider::Acp, temporary.path(), "unsubmitted");
    codex_request_log(temporary.path(), &mut req);
    req.images.push(image.clone());
    let mut run = launch(req).await.unwrap();
    assert!(
        matches!(run.events.recv().await,Some(ProviderEvent::Failed { message }) if message.contains("ACP image prompts"))
    );
    assert_eq!(codex_frames(temporary.path()).len(), 1);
    let mut req = request(Provider::OpenCode, temporary.path(), "unsubmitted");
    req.command = Some("/nonexistent-fixture".into());
    req.images.push(image);
    assert!(matches!(
        launch(req).await,
        Err(pilsner_providers::ProviderError::Unsupported(_))
    ));
}

#[tokio::test]
async fn codex_explicit_collaboration_mode_and_service_tier_reach_native_requests() {
    for (plan, resume, model, expected_model, effort) in [
        (
            true,
            false,
            Some("requested-model"),
            "requested-model",
            "high",
        ),
        (false, true, None, "native-model", "low"),
    ] {
        let temporary = TempDir::new().unwrap();
        let mut req = request(Provider::Codex, temporary.path(), "hello");
        codex_request_log(temporary.path(), &mut req);
        req.env
            .insert("CODEX_CONTROLS_MODEL".into(), "native-model".into());
        req.codex_plan_mode = Some(plan);
        req.codex_service_tier = Some(if plan { "priority" } else { "default" }.into());
        req.model = model.map(str::to_owned);
        if plan {
            req.thinking_option_id = Some(effort.into());
        }
        if resume {
            req.session_id = Some("synthetic-thread".into());
        }
        let tier = req.codex_service_tier.clone().unwrap();
        let mut run = launch(req).await.unwrap();
        while let Some(event) = run.events.recv().await {
            if event.is_terminal() {
                assert_eq!(event, ProviderEvent::Completed);
                break;
            }
        }
        let frames = codex_frames(temporary.path());
        let thread = &frames.iter().find(|msg| msg["id"] == 2).unwrap();
        let turn = &frames
            .iter()
            .find(|msg| msg["method"] == "turn/start")
            .unwrap()["params"];
        assert_eq!(
            thread["method"],
            if resume {
                "thread/resume"
            } else {
                "thread/start"
            }
        );
        assert_eq!(thread["params"]["approvalPolicy"], "never");
        assert_eq!(thread["params"]["serviceTier"], tier);
        assert_eq!(turn["serviceTier"], tier);
        assert_eq!(
            turn["collaborationMode"],
            serde_json::json!({
                "mode":if plan {"plan"} else {"default"},
                "settings":{"model":expected_model,"reasoning_effort":effort,"developer_instructions":null}
            })
        );
        assert_eq!(
            turn["effort"].as_str(),
            if plan { Some(effort) } else { None }
        );
    }
}

#[tokio::test]
async fn codex_mode_without_model_fails_before_sending_prompt_and_unset_preserves_wire() {
    for mode in [None, Some(true), Some(false)] {
        let temporary = TempDir::new().unwrap();
        let mut req = request(Provider::Codex, temporary.path(), "hello");
        codex_request_log(temporary.path(), &mut req);
        req.codex_plan_mode = mode;
        let mut run = launch(req).await.unwrap();
        let failure = loop {
            let event = run.events.recv().await.expect("terminal event");
            if event.is_terminal() {
                break event;
            }
        };
        let frames = codex_frames(temporary.path());
        let thread = &frames.iter().find(|msg| msg["id"] == 2).unwrap()["params"];
        assert!(thread.get("serviceTier").is_none());
        let turn = frames.iter().find(|msg| msg["method"] == "turn/start");
        if mode.is_none() {
            assert_eq!(failure, ProviderEvent::Completed);
            let turn = &turn.unwrap()["params"];
            assert!(turn.get("collaborationMode").is_none());
            assert!(turn.get("serviceTier").is_none());
        } else {
            assert!(
                matches!(failure,ProviderEvent::Failed {message} if message.contains("resolved model"))
            );
            assert!(turn.is_none());
        }
    }
}

#[tokio::test]
async fn non_codex_and_invalid_tier_are_rejected_before_process_spawn() {
    let temporary = TempDir::new().unwrap();
    let mut req = request(Provider::Pi, temporary.path(), "hello");
    req.command = Some("/nonexistent-fixture".into());
    req.codex_plan_mode = Some(false);
    assert!(matches!(
        launch(req).await,
        Err(pilsner_providers::ProviderError::Unsupported(_))
    ));
    let mut req = request(Provider::Codex, temporary.path(), "hello");
    req.command = Some("/nonexistent-fixture".into());
    req.codex_service_tier = Some("not a tier".into());
    assert!(matches!(
        launch(req).await,
        Err(pilsner_providers::ProviderError::Protocol(_))
    ));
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

async fn reopen_acp(scenario: &str) -> Vec<ProviderEvent> {
    let cwd = TempDir::new().unwrap();
    let mut request = request(Provider::Acp, cwd.path(), "follow up");
    request.session_id = Some("saved-session".into());
    request.model = Some("new".into());
    request
        .env
        .insert("ACP_REOPEN_FIXTURE".into(), scenario.into());
    let mut run = launch(request).await.unwrap();
    timeout(Duration::from_secs(6), async {
        let mut events = Vec::new();
        while let Some(event) = run.events.recv().await {
            events.push(event);
        }
        events
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn acp_reopens_the_saved_session_without_replaying_history_into_the_next_turn() {
    for scenario in ["resume", "load"] {
        assert_eq!(
            reopen_acp(scenario).await,
            [
                ProviderEvent::SessionStarted {
                    session_id: "saved-session".into()
                },
                ProviderEvent::ReasoningDelta {
                    text: "new thought".into()
                },
                ProviderEvent::TextDelta {
                    text: "new reply".into()
                },
                ProviderEvent::Completed,
            ],
            "{scenario}"
        );
    }
}

#[tokio::test]
async fn acp_reopen_never_prompts_after_an_unsupported_or_invalid_acknowledgment() {
    for (scenario, expected) in [
        ("unsupported", "does not support ACP session resume"),
        ("rejected", "Saved session no longer exists"),
        ("wrong-session", "ACP returned a different session ID"),
        (
            "invalid-result",
            "ACP session open returned an invalid result",
        ),
    ] {
        let events = reopen_acp(scenario).await;
        assert!(
            matches!(&events[..], [ProviderEvent::Failed { message }] if message.contains(expected)),
            "{scenario}: {events:?}"
        );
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
async fn acp_model_selection_cannot_select_a_neighboring_fx_control() {
    let cwd = TempDir::new().unwrap();
    for (model, expected) in [("codex", true), ("gateway", false), ("true", false)] {
        let mut req = request(Provider::Acp, cwd.path(), "hello");
        req.model = Some(model.into());
        req.env.insert("ACP_FX_MODEL_FIXTURE".into(), model.into());
        let mut run = launch(req).await.unwrap();
        let terminal = timeout(Duration::from_secs(5), async {
            loop {
                let event = run.events.recv().await.unwrap();
                if event.is_terminal() {
                    break event;
                }
            }
        })
        .await
        .unwrap();
        if expected {
            assert_eq!(terminal, ProviderEvent::Completed);
        } else {
            assert!(matches!(terminal, ProviderEvent::Failed { message }
                if message.contains("does not support ACP model")));
        }
    }
}

#[tokio::test]
async fn acp_prefers_thinking_levels_and_still_routes_legacy_toggles() {
    let cwd = TempDir::new().unwrap();
    for value in ["high", "false", "true", "unlisted"] {
        let mut req = request(Provider::Acp, cwd.path(), "hello");
        req.thinking_option_id = Some(value.into());
        req.env
            .insert("ACP_THINKING_SELECTOR_FIXTURE".into(), value.into());
        let mut run = launch(req).await.unwrap();
        let terminal = timeout(Duration::from_secs(5), async {
            loop {
                let event = run.events.recv().await.unwrap();
                if event.is_terminal() {
                    break event;
                }
            }
        })
        .await
        .unwrap();
        if value == "unlisted" {
            assert!(matches!(terminal, ProviderEvent::Failed { message }
                if message.contains("does not support ACP thinking")));
        } else {
            assert_eq!(terminal, ProviderEvent::Completed, "{value}");
        }
    }
}

#[tokio::test]
async fn typed_acp_booleans_require_advertisement_and_acknowledgment_before_prompt() {
    let cwd = TempDir::new().unwrap();
    for (scenario, error) in [
        ("ok", None),
        ("ambiguous", Some("not an unambiguous boolean")),
        ("unadvertised", Some("does not support ACP boolean option")),
        ("bad-advertisement", Some("invalid boolean option")),
        ("bad-ack", Some("did not apply ACP boolean option")),
        ("rejected", Some("rejected a boolean option")),
        (
            "invalidates-first",
            Some("changed a requested boolean option"),
        ),
    ] {
        let mut req = request(Provider::Acp, cwd.path(), "hello");
        req.env
            .insert("ACP_BOOLEAN_FIXTURE".into(), scenario.into());
        req.acp_boolean_options = [
            ("fast".into(), true),
            (
                if scenario == "unadvertised" {
                    "missing"
                } else {
                    "another"
                }
                .into(),
                false,
            ),
        ]
        .into();
        let mut run = launch(req).await.unwrap();
        let terminal = timeout(Duration::from_secs(5), async {
            loop {
                let event = run.events.recv().await.unwrap();
                if event.is_terminal() {
                    break event;
                }
            }
        })
        .await
        .unwrap();
        if let Some(expected) = error {
            assert!(
                matches!(&terminal, ProviderEvent::Failed { message }
                if message.contains(expected) && !message.contains("private fixture detail")),
                "{scenario}: {terminal:?}"
            );
        } else {
            assert_eq!(terminal, ProviderEvent::Completed);
        }
    }

    let mut req = request(Provider::Claude, cwd.path(), "not launched");
    req.command = Some("/nonexistent-fixture".into());
    req.acp_boolean_options.insert("fast".into(), true);
    assert!(matches!(
        launch(req).await,
        Err(pilsner_providers::ProviderError::Unsupported(_))
    ));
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

#[tokio::test]
async fn codex_routes_only_proven_children_and_never_targets_them_with_parent_controls() {
    use pilsner_providers::{ProviderChildStatus, ProviderChildTool, ProviderChildUpdate};

    let cwd = TempDir::new().unwrap();
    let mut request = request(Provider::Codex, cwd.path(), "child-observation");
    request.timeout = Some(Duration::from_secs(15));
    let mut run = launch(request).await.unwrap();

    timeout(Duration::from_secs(10), async {
        let mut observations = Vec::new();
        let mut text = String::new();
        let mut parent_tool = false;
        let mut guided = false;
        while let Some(event) = run.events.recv().await {
            assert!(
                !serde_json::to_string(&event)
                    .unwrap()
                    .contains("private-fixture")
            );
            match event {
                ProviderEvent::TextDelta { text: chunk } => text.push_str(&chunk),
                ProviderEvent::Native { kind, payload } if kind == "item/started" => {
                    assert_eq!(payload["params"]["item"]["id"], "parent-tool");
                    parent_tool = true;
                }
                ProviderEvent::ChildObserved { observation } => {
                    if let ProviderChildUpdate::Status {
                        status: ProviderChildStatus::Completed,
                    } = observation.update
                    {
                        assert_eq!(observation.thread_id, "child");
                        run.control
                            .steer("continue the parent".into())
                            .await
                            .unwrap();
                        guided = true;
                    }
                    observations.push(observation);
                }
                ProviderEvent::Completed => break,
                event if event.is_terminal() => panic!("unexpected terminal event: {event:?}"),
                _ => {}
            }
        }
        assert!(parent_tool && guided);
        assert_eq!(text, "child-observation");
        assert_eq!(observations.len(), 9, "{observations:?}");
        assert_eq!(observations[0].parent_thread_id, "synthetic-thread");
        assert_eq!(observations[0].thread_id, "child");
        assert_eq!(observations[0].call_id, "spawn-call");
        assert_eq!(observations[0].update, ProviderChildUpdate::Started);
        assert_eq!(observations[1].thread_id, "child");
        assert_eq!(
            observations[1].update,
            ProviderChildUpdate::TurnStarted {
                turn_id: "child-turn".into()
            }
        );
        assert_eq!(observations[2].parent_thread_id, "child");
        assert_eq!(observations[2].thread_id, "grandchild");
        assert_eq!(observations[2].call_id, "nested-call");
        assert_eq!(observations[2].update, ProviderChildUpdate::Started);
        for (index, (thread, text)) in [
            ("child", "child-only"),
            ("child", " suffix"),
            ("grandchild", "nested-only"),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(observations[index + 3].thread_id, thread);
            assert_eq!(
                observations[index + 3].update,
                ProviderChildUpdate::TextDelta { text: text.into() }
            );
        }
        for (index, completed) in [(6, false), (7, true)] {
            assert_eq!(observations[index].thread_id, "child");
            assert_eq!(
                observations[index].update,
                ProviderChildUpdate::Tool {
                    item_id: "tool".into(),
                    kind: ProviderChildTool::CommandExecution,
                    completed,
                }
            );
        }
    })
    .await
    .unwrap();
}
