#![cfg(unix)]

use pilsner_providers::{LaunchRequest, Provider, ProviderEvent};
use pilsner_runtime::{AgentRuntime, RuntimeEvent, SendBehavior};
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
    assert!(runtime.stop().await.unwrap());
    wait_for(&mut events, |e| matches!(e, RuntimeEvent::Provider { id, event: ProviderEvent::Cancelled } if *id == active)).await;
    let snapshot = runtime.snapshot().await.unwrap();
    assert!(snapshot.held && snapshot.active_turn.is_none());
    assert_eq!(snapshot.queue[0].id, queued);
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
