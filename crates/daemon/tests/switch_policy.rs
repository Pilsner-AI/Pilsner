//! A queued provider switch must recheck target policy after admission.
#![cfg(unix)]
use anyhow::{Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    read_endpoint, serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};

#[derive(Default)]
struct SwitchPolicy {
    denied: AtomicBool,
    allowed_checks: AtomicUsize,
    denied_checks: AtomicUsize,
}

impl AccessPolicy for SwitchPolicy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        ensure!(origin == Origin::Local, "expected local test owner");
        if method == "agent.configure.effective" && input["provider"] == "pi" {
            ensure!(
                input["model"] == "review-target",
                "expected resolved target model"
            );
            if self.denied.load(Ordering::SeqCst) {
                self.denied_checks.fetch_add(1, Ordering::SeqCst);
                anyhow::bail!("target configuration no longer permitted");
            }
            self.allowed_checks.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[tokio::test]
async fn queued_switch_is_held_when_target_configuration_policy_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    pilsner_daemon::init_home(&home)?;
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../providers/tests/permissions_fixture.py");
    let started = dir.path().join("target-started");
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0",
            "providers":{
                "codex":{"command":"python3","args":[source,"codex"],
                         "env":{"PILSNER_PERMISSION_FIXTURE":"file"}},
                "pi":{"command":"python3","args":["-c",
                       "from pathlib import Path; import sys; Path(sys.argv[1]).touch()",started],
                      "models":[{"id":"review-target"}]}
            }
        }))?,
    )?;
    let policy = Arc::new(SwitchPolicy::default());
    let server = tokio::spawn(serve_with_policy(home.clone(), None, None, policy.clone()));
    let tick = Duration::from_millis(15);
    let ep = timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(ep) = read_endpoint(&home) {
                break ep;
            }
            sleep(tick).await;
        }
    })
    .await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(&format!("ws://{}/ws", ep.listen), Auth::Local(token)).await?;
    let agent = client
        .request(
            "agent.create",
            json!({"cwd":dir.path(),"provider":"codex","prompt":"first"}),
        )
        .await?;
    let id = &agent["id"];
    let request = timeout(Duration::from_secs(10), async {
        loop {
            let listed = client.request("permission.list", json!({"id":id})).await?;
            if let Some(request) = listed[0]["id"].as_str() {
                break Ok::<_, anyhow::Error>(request.to_owned());
            }
            sleep(tick).await;
        }
    })
    .await??;

    client
        .send_session(json!({
            "type":"agent.provider.switch.request","requestId":"switch-admission","agentId":id,
            "provider":"pi","model":"review-target","messageId":"queued-switch",
            "text":"This must not fall back to the source provider.","activeTurnBehavior":"queue"
        }))
        .await?;
    let accepted = timeout(Duration::from_secs(8), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            if message["payload"]["requestId"] == "switch-admission" {
                break Ok::<_, anyhow::Error>(message.clone());
            }
        }
    })
    .await??;
    assert_eq!(accepted["type"], "agent.provider.switch.response");
    assert_eq!(accepted["payload"]["accepted"], true, "{accepted}");
    assert_eq!(accepted["payload"]["deliveryStatus"], "queued");
    assert!(policy.allowed_checks.load(Ordering::SeqCst) > 0);
    assert!(!started.exists());

    policy.denied.store(true, Ordering::SeqCst);
    client
        .request(
            "permission.resolve",
            json!({"id":id,"requestId":request,"choice":"deny"}),
        )
        .await?;
    let queued = timeout(Duration::from_secs(8), async {
        loop {
            let queued = client.request("queue.list", json!({"id":id})).await?;
            if queued[0]["held"] == true {
                break Ok::<_, anyhow::Error>(queued);
            }
            sleep(tick).await;
        }
    })
    .await??;
    assert!(policy.denied_checks.load(Ordering::SeqCst) > 0);
    assert_eq!(queued.as_array().unwrap().len(), 1);
    assert_eq!(
        queued[0]["text"].as_str().or(queued[0]["prompt"].as_str()),
        Some("This must not fall back to the source provider.")
    );
    assert!(!started.exists());
    let record = client.request("agent.get", json!({"id":id})).await?;
    assert_eq!(record["provider"], "codex");
    assert_eq!(record["sessionId"], "fixture-thread");
    let events = client.request("agent.logs", json!({"id":id})).await?;
    let events = events.as_array().unwrap();
    assert!(events.iter().any(|row| row["kind"] == "completed"));
    assert!(events.iter().all(|row| row["kind"] != "provider_switch"));
    assert_eq!(
        events
            .iter()
            .filter(|row| row["kind"] == "user_message")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|row| row["kind"] == "session_started")
            .count(),
        1
    );

    // Restoring policy alone does not release explicitly held queued work.
    policy.denied.store(false, Ordering::SeqCst);
    let still_held = client.request("queue.list", json!({"id":id})).await?;
    assert_eq!(still_held[0]["held"], true);
    client.request("daemon.stop", json!({})).await?;
    timeout(Duration::from_secs(5), server).await???;
    Ok(())
}
