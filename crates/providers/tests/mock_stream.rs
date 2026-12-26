use pilsner_providers::{LaunchRequest, Provider, ProviderEvent, launch};
use std::time::Duration;
use tokio::time::timeout;

async fn receive(run: &mut pilsner_providers::ProviderRun) -> ProviderEvent {
    timeout(Duration::from_secs(2), run.events.recv())
        .await
        .expect("mock is blocked")
        .expect("mock closed early")
}

#[tokio::test]
async fn explicit_stream_settings_split_the_reply_and_keep_utf8_intact() {
    let mut request = LaunchRequest::new(Provider::Mock, ".", "ordinary prompt");
    request
        .env
        .insert("PILSNER_MOCK_STREAM_CHUNKS".into(), "3".into());
    request
        .env
        .insert("PILSNER_MOCK_STREAM_INTERVAL_MS".into(), "5".into());
    request.env.insert(
        "PILSNER_MOCK_ASSISTANT_RESPONSE".into(),
        "hello\u{1f34a}world".into(),
    );
    let mut run = launch(request).await.unwrap();
    assert!(matches!(
        receive(&mut run).await,
        ProviderEvent::SessionStarted { .. }
    ));
    let mut reply = String::new();
    for _ in 0..3 {
        let ProviderEvent::TextDelta { text } = receive(&mut run).await else {
            panic!("missing chunk")
        };
        reply.push_str(&text);
    }
    assert_eq!(reply, "hello\u{1f34a}world");
    assert_eq!(receive(&mut run).await, ProviderEvent::Completed);
}

#[tokio::test]
async fn slow_model_steers_and_cancels_before_the_next_tick() {
    let mut request = LaunchRequest::new(Provider::Mock, ".", "ordinary prompt");
    request.model = Some("one-minute-stream".into());
    // Keep the next scheduled event well after the control deadline.
    request
        .env
        .insert("PILSNER_MOCK_STREAM_CHUNKS".into(), "8".into());
    request
        .env
        .insert("PILSNER_MOCK_STREAM_INTERVAL_MS".into(), "10000".into());
    let mut run = launch(request).await.unwrap();
    assert!(matches!(
        receive(&mut run).await,
        ProviderEvent::SessionStarted { .. }
    ));
    assert!(matches!(
        receive(&mut run).await,
        ProviderEvent::TextDelta { .. }
    ));
    timeout(
        Duration::from_secs(2),
        run.control.steer("follow-up".into()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        matches!(receive(&mut run).await, ProviderEvent::TextDelta { text }
        if text.contains("Fixture received: follow-up"))
    );
    timeout(Duration::from_secs(2), run.control.cancel())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receive(&mut run).await, ProviderEvent::Cancelled);
    assert_eq!(
        timeout(Duration::from_secs(2), run.events.recv())
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn rejects_invalid_and_excessive_stream_timing_before_spawning() {
    for (chunks, delay) in [("0", "5"), ("1", "10001"), ("120", "1001")] {
        let mut request = LaunchRequest::new(Provider::Mock, ".", "ordinary prompt");
        request
            .env
            .insert("PILSNER_MOCK_STREAM_CHUNKS".into(), chunks.into());
        request
            .env
            .insert("PILSNER_MOCK_STREAM_INTERVAL_MS".into(), delay.into());
        assert!(
            launch(request)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("mock stream")
        );
    }
}
