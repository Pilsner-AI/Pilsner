#![cfg(unix)]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct Policy(AtomicBool);

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, _: &Value) -> Result<()> {
        ensure!(
            method != "project.list.request" || self.0.load(Ordering::SeqCst),
            "fixture policy detail"
        );
        Ok(())
    }
}

async fn suggestions(client: &mut Client) -> Result<Value> {
    client
        .send_session(json!({"type":"project.suggestions.request","requestId":"fixture"}))
        .await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frame = client.recv().await?;
            if frame["message"]["payload"]["requestId"] == "fixture" {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn password_admission_and_project_policy_do_not_grant_snapshot_reads() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?.join("host");
    init_home(&home)?;
    let password = "synthetic-suggestions-password";
    let password_file = home.join("fixture-password");
    fs::write(&password_file, password)?;
    fs::write(
        home.join("config.json"),
        json!({"passwordFile":password_file}).to_string(),
    )?;
    fs::write(home.join("data/project-suggestion-sources.json"), "{")?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(
            home.clone(),
            Some("127.0.0.1:0".into()),
            None,
            policy.clone(),
        ),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut visitor = Client::connect(&url, Auth::Password(password.into())).await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token)).await?;
    let blocked = suggestions(&mut owner).await?;
    assert_eq!(blocked["payload"]["code"], "access_denied");
    assert!(!blocked.to_string().contains("fixture policy detail"));
    policy.0.store(true, Ordering::SeqCst);
    let blocked = suggestions(&mut visitor).await?;
    assert_eq!(blocked["payload"]["code"], "access_denied");
    let owner_response = suggestions(&mut owner).await?;
    assert_eq!(owner_response["type"], "project.suggestions.response");
    assert_eq!(
        owner_response["payload"]["providerErrors"][0]["provider"],
        "codex"
    );
    daemon.stop(&mut owner).await
}
