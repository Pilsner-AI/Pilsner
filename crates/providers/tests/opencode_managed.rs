#![cfg(unix)]

use base64::{Engine, engine::general_purpose::STANDARD};
use pilsner_providers::{LaunchRequest, Provider, ProviderEvent, ProviderRun, launch};
use std::{fs, path::Path, process::Command, time::Duration};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

const PASSWORD: &str = "synthetic-private-service-password-01234567";
const OWNER: &str = "ses_managed_fixture";
const JOB: &str = "sh_managed_fixture";
const BUDGET: Duration = Duration::from_secs(15);

struct Fixture(TempDir);

impl Fixture {
    async fn start(scenario: &str) -> (Self, ProviderRun) {
        assert_eq!(PASSWORD.len(), 43);
        let fixture = Self(TempDir::new().unwrap());
        // Executing a freshly written file can race a concurrent test's fork
        // on Linux. Keep only the provider's private state in the tempdir.
        let mut request = LaunchRequest::new(Provider::OpenCode, fixture.0.path(), "first");
        request.command =
            Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/opencode_managed_fixture.py"));
        request.session_id = Some(OWNER.into());
        request.retain_native_background = true;
        request.timeout = Some(BUDGET);
        for (name, value) in [
            ("FIXTURE_SCENARIO", scenario.into()),
            ("FIXTURE_PASSWORD", PASSWORD.into()),
            ("FIXTURE_OWNER", OWNER.into()),
            ("FIXTURE_JOB", JOB.into()),
        ] {
            request.env.insert(name.into(), value);
        }
        for name in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"] {
            request
                .env
                .insert(name.into(), fixture.0.path().to_str().unwrap().into());
        }
        let run = timeout(BUDGET, launch(request)).await.unwrap().unwrap();
        (fixture, run)
    }

    fn mark(&self, name: &str) {
        fs::write(self.0.path().join(name), "").unwrap();
    }

    async fn wait_for(&self, name: &str) {
        timeout(BUDGET, async {
            while !self.0.path().join(name).exists() {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("fixture did not reach {name}"));
    }

    fn assert_reaped(&self, turn: &str) {
        let mut remaining = Vec::new();
        for name in ["service.pid", turn] {
            let pid = fs::read_to_string(self.0.path().join(name)).unwrap();
            // The POSIX check succeeds even for a process that exited but awaits reaping.
            let status = Command::new("sh")
                .args(["-c", "kill -0 \"$1\" 2>/dev/null", "sh", pid.trim()])
                .status()
                .unwrap();
            if status.code() != Some(1) {
                remaining.push(format!("{name} ({pid}): {status}"));
            }
        }
        assert!(remaining.is_empty(), "processes remain: {remaining:?}");
    }
}

async fn next(run: &mut ProviderRun) -> ProviderEvent {
    timeout(BUDGET, run.events.recv())
        .await
        .expect("provider event timed out")
        .expect("provider closed before expected event")
}

async fn until_terminal(run: &mut ProviderRun) -> Vec<ProviderEvent> {
    timeout(BUDGET, async {
        let mut events = Vec::new();
        loop {
            let event = next(run).await;
            let terminal = event.is_terminal();
            events.push(event);
            if terminal {
                return events;
            }
        }
    })
    .await
    .unwrap()
}

async fn active(run: &mut ProviderRun) {
    timeout(BUDGET, async {
        loop {
            match next(run).await {
                ProviderEvent::TextDelta { text } if text == "ready" => return,
                event if event.is_terminal() => panic!("turn ended before ready: {event:?}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn active_cancellation_reaps_turn_and_service_before_terminal() {
    let (fixture, mut run) = Fixture::start("cancel").await;
    active(&mut run).await;
    timeout(BUDGET, run.control.cancel())
        .await
        .unwrap()
        .unwrap();
    let events = until_terminal(&mut run).await;
    assert_eq!(events.last(), Some(&ProviderEvent::Cancelled));
    fixture.assert_reaped("first.pid");
}

#[tokio::test]
async fn active_failure_reaps_turn_and_service_before_terminal() {
    let (fixture, mut run) = Fixture::start("fail").await;
    active(&mut run).await;
    fixture.mark("fail");
    let events = until_terminal(&mut run).await;
    assert!(matches!(events.last(), Some(ProviderEvent::Failed { .. })));
    fixture.assert_reaped("first.pid");
}

#[tokio::test]
async fn managed_events_exclude_foreign_frames_and_private_credentials() {
    let (_fixture, mut run) = Fixture::start("redact").await;
    let events = until_terminal(&mut run).await;
    assert!(
        matches!(events.last(), Some(ProviderEvent::Failed { message })
        if message.contains("owned failure"))
    );
    assert!(timeout(BUDGET, run.events.recv()).await.unwrap().is_none());
    let basic = STANDARD.encode(format!("opencode:{PASSWORD}"));
    let serialized = serde_json::to_string(&events).unwrap();
    for forbidden in [
        PASSWORD,
        basic.as_str(),
        "ses_foreign_fixture",
        "FOREIGN_PAYLOAD",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "private fixture data escaped"
        );
    }
    assert!(events.iter().any(
        |event| matches!(event, ProviderEvent::TextDelta { text } if text.starts_with("owned reply"))
    ));
}

#[tokio::test]
async fn transient_poll_preserves_the_job_and_last_stop_allows_one_followup() {
    let (fixture, mut run) = Fixture::start("poll").await;
    let events = until_terminal(&mut run).await;
    assert_eq!(events.last(), Some(&ProviderEvent::Completed));
    assert!(events.iter().any(|event| matches!(
        event, ProviderEvent::BackgroundWork { items } if items.len() == 1 && items[0].id == JOB
    )));
    fixture.wait_for("poll-failed").await;
    // The fixture marks the subsequent successful poll, before any explicit stop request.
    tokio::select! {
        () = fixture.wait_for("poll-retried") => {}
        event = next(&mut run) => panic!("transient poll changed the roster or ended the turn: {event:?}"),
    }
    timeout(BUDGET, run.control.stop_native_job(JOB.into()))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(next(&mut run).await, ProviderEvent::BackgroundWork { items } if items.is_empty())
    );
    assert_eq!(
        fs::read_to_string(fixture.0.path().join("stops")).unwrap(),
        format!("{JOB}\n")
    );
    timeout(
        BUDGET,
        run.control.continue_background("followup".into(), vec![]),
    )
    .await
    .unwrap()
    .unwrap();
    let events = until_terminal(&mut run).await;
    assert_eq!(events.last(), Some(&ProviderEvent::Completed));
    assert_eq!(
        events.iter().filter(|event| matches!(event, ProviderEvent::TextDelta { text } if text == "followup reply")).count(),
        1
    );
    assert_eq!(
        fs::read_to_string(fixture.0.path().join("turns")).unwrap(),
        "first\nfollowup\n"
    );
    fixture.assert_reaped("followup.pid");
}
