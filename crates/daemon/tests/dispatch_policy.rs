//! Exercise a policy change while the provider is awaiting a user decision.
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
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};

struct HostPolicy(AtomicBool);
impl AccessPolicy for HostPolicy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        ensure!(origin == Origin::Local, "expected local test owner");
        if method == "agent.turn" {
            ensure!(
                input["provider"] == "codex" && input["model"] == "review-model",
                "expected resolved provider and model"
            );
            ensure!(self.0.load(Ordering::SeqCst), "turn no longer permitted");
        }
        Ok(())
    }
}

#[tokio::test]
async fn accepted_prompt_is_held_when_turn_authority_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    pilsner_daemon::init_home(&home)?;
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../providers/tests/permissions_fixture.py");
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{"codex":{"command":"python3",
            "args":[fixture,"codex"],"env":{"PILSNER_PERMISSION_FIXTURE":"file"},
            "models":[{"id":"review-model","aliases":["review"]}],"defaultModel":"review"}}
        }))?,
    )?;
    let policy = Arc::new(HostPolicy(AtomicBool::new(true)));
    let server = tokio::spawn(serve_with_policy(home.clone(), None, None, policy.clone()));
    let delay = Duration::from_millis(15);
    let ep = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(ep) = read_endpoint(&home) {
                break ep;
            }
            sleep(delay).await;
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
            let list = client.request("permission.list", json!({"id":id})).await?;
            if let Some(request) = list[0]["id"].as_str() {
                break Ok::<_, anyhow::Error>(request.to_owned());
            }
            sleep(delay).await;
        }
    })
    .await??;
    let receipt = client
        .request("agent.send", json!({"id":id,"prompt":"second"}))
        .await?;
    policy.0.store(false, Ordering::SeqCst);
    client
        .request(
            "permission.resolve",
            json!({"id":id,"requestId":request,"choice":"deny"}),
        )
        .await?;
    timeout(Duration::from_secs(5), async {
        loop {
            let a = client.request("agent.get", json!({"id":id})).await?;
            if a["status"] == "error" {
                break Ok::<_, anyhow::Error>(());
            }
            sleep(delay).await;
        }
    })
    .await??;
    let queued = client.request("queue.list", json!({"id":id})).await?;
    assert_eq!(queued[0]["id"], receipt["messageId"]);
    assert_eq!(queued[0]["held"], true);
    let logs = client.request("agent.logs", json!({"id":id})).await?;
    let rows = logs.as_array().unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| row["kind"] == "user_message")
            .count(),
        1
    );
    assert_eq!(
        rows.last().unwrap()["data"]["message"],
        "turn no longer permitted"
    );
    client.request("daemon.stop", json!({})).await?;
    timeout(Duration::from_secs(5), server).await???;
    Ok(())
}
