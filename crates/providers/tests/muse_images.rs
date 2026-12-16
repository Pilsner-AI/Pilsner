#![cfg(unix)]

use pilsner_providers::{
    LaunchRequest, PromptImage, Provider, ProviderError, ProviderEvent, launch,
};
use std::{path::Path, time::Duration};
use tokio::time::timeout;

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

fn input(cwd: &Path, prompt: &str) -> LaunchRequest {
    let mut request = LaunchRequest::new(Provider::Muse, cwd, prompt);
    request.command = Some("python3".into());
    request.args = vec![
        "-B".into(),
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/muse_image_fixture.py").into(),
        cwd.join("journal").to_str().unwrap().into(),
    ];
    request.images.push(PromptImage {
        data: PNG.into(),
        mime_type: "image/png".into(),
    });
    request.timeout = Some(Duration::from_secs(5));
    request
}

#[tokio::test]
async fn msp_sends_text_and_image_then_resumes_with_only_an_image() {
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().canonicalize().unwrap();
    for (prompt, resume, turn) in [
        ("Inspect this image", false, "mixed"),
        ("", true, "image-only"),
    ] {
        let mut request = input(&cwd, prompt);
        if resume {
            request.session_id = Some("msp-image-fixture".into());
        }
        let mut run = launch(request).await.unwrap();
        let events = timeout(Duration::from_secs(8), async {
            let mut events = Vec::new();
            while let Some(event) = run.events.recv().await {
                events.push(event);
            }
            events
        })
        .await
        .unwrap();
        // The peer echoes the raw image in a user item; only the typed answer is delivered.
        assert_eq!(
            events,
            [
                ProviderEvent::SessionStarted {
                    session_id: "msp-image-fixture".into()
                },
                ProviderEvent::TextDelta {
                    text: format!("seen:{turn}")
                },
                ProviderEvent::Completed,
            ]
        );
    }
}

#[tokio::test]
async fn muse_rejects_invalid_image_inputs_before_spawning() {
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().canonicalize().unwrap();
    for (mime, data, count) in [
        ("application/pdf", PNG, 1),
        ("image/png", "not base64", 1),
        ("image/png", PNG, 17),
        ("image/png", PNG, 0),
    ] {
        let mut request = input(&cwd, "");
        request.command = Some("/nonexistent-fixture".into());
        request.images = vec![
            PromptImage {
                mime_type: mime.into(),
                data: data.into()
            };
            count
        ];
        assert!(matches!(
            launch(request).await,
            Err(ProviderError::Protocol(_))
        ));
    }
}
