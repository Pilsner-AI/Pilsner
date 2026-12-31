#![cfg(unix)]

use pilsner_providers::{LaunchRequest, Provider, ProviderEvent};
use pilsner_runtime::{AgentRuntime, RuntimeError, RuntimeEvent, SendBehavior};
use std::{path::Path, time::Duration};
use tempfile::TempDir;
use tokio::{sync::mpsc, time::timeout};

fn template(cwd: &Path) -> LaunchRequest {
    let mut request = LaunchRequest::new(Provider::Codex, cwd, "");
    request.command = Some("python3".into());
    request.args = vec![
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../providers/tests/provider_fixture.py"
        )
        .into(),
        "codex".into(),
    ];
    request.timeout = Some(Duration::from_secs(4));
    request
}

async fn wait_for(
    events: &mut mpsc::Receiver<RuntimeEvent>,
    mut pred: impl FnMut(&RuntimeEvent) -> bool,
) -> RuntimeEvent {
    timeout(Duration::from_secs(6), async {
        loop {
            let event = events.recv().await.unwrap();
            if pred(&event) {
                return event;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn image_steer_queues_intact_and_later_text_carries_no_image() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("image-rpc.jsonl");
    let mut request = template(dir.path());
    request.env.insert(
        "CODEX_CONTROLS_LOG".into(),
        log.to_string_lossy().into_owned(),
    );
    let (sink, mut events) = mpsc::channel(32);
    let runtime = AgentRuntime::spawn_durable(request, sink);
    let active = runtime
        .send("hold".into(), SendBehavior::Queue)
        .await
        .unwrap();
    wait_for(&mut events,|event|matches!(event,RuntimeEvent::Provider{id,event:ProviderEvent::TextDelta{..}} if *id==active)).await;
    let image = runtime
        .send_with_images(
            "image turn".into(),
            vec![pilsner_runtime::PromptImage {
                data: "Zml4dHVyZQ==".into(),
                mime_type: "image/png".into(),
            }],
            SendBehavior::Steer,
        )
        .await
        .unwrap();
    assert_eq!(runtime.snapshot().await.unwrap().queue[0].id, image);
    assert!(runtime.steer_active("release".into()).await.unwrap());
    let text = runtime
        .send("text after".into(), SendBehavior::Queue)
        .await
        .unwrap();
    wait_for(&mut events,|event|matches!(event,RuntimeEvent::Provider{id,event:ProviderEvent::Completed} if *id==image)).await;
    wait_for(&mut events,|event|matches!(event,RuntimeEvent::Provider{id,event:ProviderEvent::Completed} if *id==text)).await;
    let log = std::fs::read_to_string(log).unwrap();
    let inputs = log
        .lines()
        .filter(|line| line.contains("\"method\": \"turn/start\""))
        .collect::<Vec<_>>();
    assert_eq!(inputs.len(), 3);
    assert!(!inputs[0].contains("localImage"));
    assert!(inputs[1].contains("image turn") && inputs[1].contains("localImage"));
    assert!(inputs[2].contains("text after") && !inputs[2].contains("localImage"));
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("\"method\": \"turn/steer\""))
            .count(),
        1
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn stop_holds_existing_prompts_and_new_admission_resumes_in_order() {
    let dir = TempDir::new().unwrap();
    let (sink, mut events) = mpsc::channel(32);
    let runtime = AgentRuntime::spawn_durable(template(dir.path()), sink);
    let active = runtime
        .send("hold".into(), SendBehavior::Queue)
        .await
        .unwrap();
    wait_for(&mut events, |e| matches!(e, RuntimeEvent::Provider { id, event: ProviderEvent::TextDelta { .. } } if *id == active)).await;
    let queued = runtime
        .send("queued".into(), SendBehavior::Queue)
        .await
        .unwrap();
    assert!(matches!(
        runtime.rebind_idle(template(dir.path())).await,
        Err(RuntimeError::Busy)
    ));
    assert!(runtime.stop().await.unwrap());
    wait_for(&mut events, |e| matches!(e, RuntimeEvent::Provider { id, event: ProviderEvent::Cancelled } if *id == active)).await;
    let snapshot = runtime.snapshot().await.unwrap();
    assert!(snapshot.held && snapshot.active_turn.is_none());
    assert_eq!(snapshot.queue[0].id, queued);
    assert!(matches!(
        runtime.rebind_idle(template(dir.path())).await,
        Err(RuntimeError::Busy)
    ));
    assert_eq!(runtime.snapshot().await.unwrap(), snapshot);
    assert!(!runtime.stop().await.unwrap());
    let newer = runtime
        .send("new".into(), SendBehavior::Queue)
        .await
        .unwrap();
    wait_for(&mut events, |e| matches!(e, RuntimeEvent::Provider { id, event: ProviderEvent::Completed } if *id == queued)).await;
    wait_for(&mut events, |e| matches!(e, RuntimeEvent::Provider { id, event: ProviderEvent::Completed } if *id == newer)).await;
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn exact_interrupt_leaves_the_next_turn_running_and_never_holds_the_queue() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("exact-interrupt.jsonl");
    let mut request = template(dir.path());
    request.env.insert(
        "CODEX_CONTROLS_LOG".into(),
        log.to_string_lossy().into_owned(),
    );
    let (sink, mut events) = mpsc::channel(32);
    let runtime = AgentRuntime::spawn_durable(request, sink);
    let first = runtime
        .send("hold".into(), SendBehavior::Queue)
        .await
        .unwrap();
    wait_for(&mut events, |event| matches!(event, RuntimeEvent::Provider { id, event: ProviderEvent::TextDelta { .. } } if *id == first)).await;
    let sibling = runtime
        .send("hold".into(), SendBehavior::Queue)
        .await
        .unwrap();
    assert!(!runtime.interrupt_exact(sibling).await.unwrap());
    assert!(runtime.interrupt_exact(first).await.unwrap());
    wait_for(&mut events, |event| matches!(event, RuntimeEvent::Provider { id, event: ProviderEvent::Cancelled } if *id == first)).await;
    wait_for(&mut events, |event| matches!(event, RuntimeEvent::Provider { id, event: ProviderEvent::TextDelta { .. } } if *id == sibling)).await;
    assert!(!runtime.interrupt_exact(first).await.unwrap());
    let snapshot = runtime.snapshot().await.unwrap();
    assert_eq!(snapshot.active_turn, Some(sibling));
    assert!(!snapshot.held);
    assert!(runtime.steer_active("finish sibling".into()).await.unwrap());
    wait_for(&mut events, |event| matches!(event, RuntimeEvent::Provider { id, event: ProviderEvent::Completed } if *id == sibling)).await;
    let log = std::fs::read_to_string(log).unwrap();
    let interrupt: Vec<_> = log
        .lines()
        .filter(|line| line.contains("\"turn/interrupt\""))
        .collect();
    assert_eq!(interrupt.len(), 1);
    assert!(
        interrupt[0].contains("synthetic-thread") && interrupt[0].contains("\"turnId\": \"t1\"")
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn exact_interrupt_timeout_does_not_kill_the_provider() {
    let dir = TempDir::new().unwrap();
    let mut request = template(dir.path());
    request.timeout = Some(Duration::from_secs(9));
    let (sink, mut events) = mpsc::channel(32);
    let runtime = AgentRuntime::spawn_durable(request, sink);
    let turn = runtime
        .send("hang".into(), SendBehavior::Queue)
        .await
        .unwrap();
    wait_for(&mut events, |event| matches!(event, RuntimeEvent::Provider { id, event: ProviderEvent::TextDelta { .. } } if *id == turn)).await;
    assert!(matches!(
        runtime.interrupt_exact(turn).await,
        Err(RuntimeError::Provider(
            pilsner_providers::ProviderError::Timeout
        ))
    ));
    assert_eq!(runtime.snapshot().await.unwrap().active_turn, Some(turn));
    assert!(!runtime.snapshot().await.unwrap().held);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn durable_steer_reports_rejection_or_lost_ack_without_internal_replay() {
    for guidance in ["reject-steer", "lost-steer"] {
        let dir = TempDir::new().unwrap();
        let (sink, mut events) = mpsc::channel(32);
        let runtime = AgentRuntime::spawn_durable(template(dir.path()), sink);
        assert!(!runtime.steer_active("inactive".into()).await.unwrap());
        runtime
            .send("hold".into(), SendBehavior::Queue)
            .await
            .unwrap();
        wait_for(&mut events, |e| {
            matches!(
                e,
                RuntimeEvent::Provider {
                    event: ProviderEvent::TextDelta { .. },
                    ..
                }
            )
        })
        .await;
        let result = runtime.steer_active(guidance.into()).await;
        if guidance == "reject-steer" {
            assert!(!result.unwrap());
        } else {
            assert!(result.is_err());
        }
        wait_for(&mut events, |e| {
            matches!(
                e,
                RuntimeEvent::Provider {
                    event: ProviderEvent::Completed,
                    ..
                }
            )
        })
        .await;
        let snapshot = runtime.snapshot().await.unwrap();
        assert!(snapshot.queue.is_empty() && snapshot.active_turn.is_none());
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn acknowledged_steer_is_not_replayed_as_another_turn() {
    let dir = TempDir::new().unwrap();
    let (sink, mut events) = mpsc::channel(32);
    let runtime = AgentRuntime::spawn_durable(template(dir.path()), sink);
    let active = runtime
        .send("hold".into(), SendBehavior::Queue)
        .await
        .unwrap();
    wait_for(&mut events, |e| matches!(e, RuntimeEvent::Provider { id, event: ProviderEvent::TextDelta { .. } } if *id == active)).await;
    let steer = runtime
        .send("steered".into(), SendBehavior::Steer)
        .await
        .unwrap();
    wait_for(&mut events, |e| matches!(e, RuntimeEvent::Steered { id, turn_id } if *id == steer && *turn_id == active)).await;
    wait_for(&mut events, |e| matches!(e, RuntimeEvent::Provider { id, event: ProviderEvent::Completed } if *id == active)).await;
    let snapshot = runtime.snapshot().await.unwrap();
    assert!(snapshot.queue.is_empty() && snapshot.active_turn.is_none());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn idle_rebind_retains_subscribers_and_uses_only_the_new_launch_template() {
    let dir = TempDir::new().unwrap();
    let (sink, mut events) = mpsc::channel(32);
    let mut old = template(dir.path());
    old.prompt = "old template prompt".into();
    let runtime = AgentRuntime::spawn_durable(old, sink);
    let mut observer = runtime.subscribe();
    let old_turn = runtime
        .send_with_images(
            "old turn prompt".into(),
            vec![pilsner_runtime::PromptImage {
                data: "Zml4dHVyZQ==".into(),
                mime_type: "image/png".into(),
            }],
            SendBehavior::Queue,
        )
        .await
        .unwrap();
    wait_for(&mut events, |event| matches!(event, RuntimeEvent::Provider { id, event: ProviderEvent::Completed } if *id == old_turn)).await;
    assert_eq!(
        runtime.snapshot().await.unwrap().session_id.as_deref(),
        Some("synthetic-thread")
    );

    let fresh_dir = TempDir::new().unwrap();
    let fresh_log = fresh_dir.path().join("fresh.jsonl");
    let mut fresh = template(fresh_dir.path());
    fresh.env.insert(
        "CODEX_CONTROLS_LOG".into(),
        fresh_log.to_string_lossy().into_owned(),
    );
    fresh.prompt = "unused rebind text".into();
    fresh.images.push(pilsner_runtime::PromptImage {
        data: "Zml4dHVyZQ==".into(),
        mime_type: "image/png".into(),
    });
    runtime.rebind_idle(fresh.clone()).await.unwrap();
    assert!(runtime.snapshot().await.unwrap().session_id.is_none());

    let fresh_turn = runtime
        .send("fresh turn".into(), SendBehavior::Queue)
        .await
        .unwrap();
    assert!(fresh_turn > old_turn);
    wait_for(&mut events, |event| matches!(event, RuntimeEvent::Provider { id, event: ProviderEvent::Completed } if *id == fresh_turn)).await;
    timeout(Duration::from_secs(2), async {
        loop {
            if matches!(observer.recv().await.unwrap(),
                RuntimeEvent::Provider { id, event: ProviderEvent::TextDelta { text } }
                if id == fresh_turn && text == "fresh turn")
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    let log = std::fs::read_to_string(&fresh_log).unwrap();
    assert!(log.contains("\"method\": \"thread/start\""));
    assert!(!log.contains("\"method\": \"thread/resume\""));
    assert!(log.contains("fresh turn"));
    assert!(!log.contains("old turn prompt"));
    assert!(!log.contains("unused rebind text"));
    assert!(!log.contains("localImage"));

    let resume_log = fresh_dir.path().join("resume.jsonl");
    fresh.env.insert(
        "CODEX_CONTROLS_LOG".into(),
        resume_log.to_string_lossy().into_owned(),
    );
    fresh.session_id = Some("synthetic-thread".into());
    runtime.rebind_idle(fresh).await.unwrap();
    let resumed = runtime
        .send("resumed turn".into(), SendBehavior::Queue)
        .await
        .unwrap();
    wait_for(&mut events, |event| matches!(event, RuntimeEvent::Provider { id, event: ProviderEvent::Completed } if *id == resumed)).await;
    let log = std::fs::read_to_string(resume_log).unwrap();
    assert!(log.contains("\"method\": \"thread/resume\""));
    assert!(log.contains("\"threadId\": \"synthetic-thread\""));
    assert!(!log.contains("localImage"));
    runtime.shutdown().await.unwrap();
}
