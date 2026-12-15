//! A completed run cannot borrow later authority to archive user work.
#![cfg(unix)]
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use self::daemon_fixture::DaemonFixture;
use anyhow::{Context, Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep, timeout};

#[derive(Default)]
struct Policy(Mutex<Vec<Value>>);

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if method == "schedule/run-once" && input["id"].is_string() {
            anyhow::bail!("automated follow-up denied");
        }
        if method == "workspace.archive" {
            let mut calls = self.0.lock().unwrap();
            calls.push(input.clone());
            ensure!(calls.len() > 1, "first archive denied");
        }
        Ok(())
    }
}

#[tokio::test]
async fn denied_archive_cannot_run_on_a_later_turn() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("host");
    let cwd = dir.path().join("workspace");
    fs::create_dir(&cwd)?;
    pilsner_daemon::init_home(&home)?;
    let provider =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../providers/tests/provider_fixture.py");
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0",
            "providers":{"codex":{"command":"/usr/bin/python3","args":["-B",provider,"codex"]}}
        }))?,
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut client = Client::connect(&url, Auth::Local(token)).await?;
    let source = client
        .request("workspace.create", json!({"cwd":cwd}))
        .await?;
    let request = json!({
        "workspaceId":source["id"],"background":true,"provider":"codex",
        "prompt":"scheduled","title":"Scheduled review","scheduleRun":{"archiveOnFinish":true}
    });
    let agent = client
        .request_keyed("agent.create", request, "automation-test-archive")
        .await?;
    let wid = agent["workspaceId"].as_str().context("run workspace")?;
    let id = agent["id"].as_str().context("run agent")?;
    assert_ne!(source["id"], wid);
    timeout(Duration::from_secs(30), async {
        while policy.0.lock().unwrap().is_empty() {
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await?;
    let denied = client
        .request_keyed(
            "agent.send.scoped",
            json!({"args":{
                "id":&id[..16],"prompt":"must not be dispatched","activeTurnBehavior":"queue"
            }}),
            "automation-denied-follow-up",
        )
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("automated follow-up denied"));
    client
        .request("agent.send", json!({"id":id,"prompt":"manual follow-up"}))
        .await?;
    timeout(Duration::from_secs(30), async {
        loop {
            let log = client.request("agent.logs", json!({"id":id})).await?;
            if log
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "completed")
                .count()
                == 2
            {
                break Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await??;
    let calls = policy.0.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["workspaceId"], wid);
    assert_eq!(calls[0]["projectId"], source["projectId"]);
    let active = client.request("workspace.list", json!({})).await?;
    for expected in [json!(wid), source["id"].clone()] {
        assert!(
            active
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["id"] == expected)
        );
    }
    assert_eq!(
        client.request("agent.get", json!({"id":id})).await?["archived"],
        false
    );
    daemon.stop(&mut client).await
}
