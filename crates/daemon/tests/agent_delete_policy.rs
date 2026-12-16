//! Authorization is checked against the resolved agent, including on receipt replay.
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
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct DeletionPolicy(Mutex<Vec<Value>>);

impl AccessPolicy for DeletionPolicy {
    fn authorize(&self, _: Origin, _: Option<&str>, action: &str, input: &Value) -> Result<()> {
        if action == "agent.delete" {
            let mut observed = self.0.lock().unwrap();
            observed.push(input.clone());
            // Revoke once at commit and once on a subsequent replay.
            ensure!(!matches!(observed.len(), 2 | 5), "private policy detail");
        }
        Ok(())
    }
}

#[tokio::test]
async fn deletion_rechecks_scope_at_commit_and_on_replay() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let project = temp.path().join("project");
    fs::create_dir(&project)?;
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(DeletionPolicy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let mut owner = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let workspace = owner
        .request("workspace.create", json!({"cwd":project}))
        .await?;
    let ws = &workspace["id"];
    let agent = owner
        .request("agent.create", json!({"workspaceId":ws,"provider":"codex"}))
        .await?;
    let id = agent["id"].as_str().unwrap();
    let selection = json!({"id":&id[..id.len()-4]});
    let args = json!({"id":id});
    for attempt in 0..4 {
        let reply = owner
            .request_keyed("agent.delete", selection.clone(), "delete-target")
            .await;
        if attempt % 2 == 0 {
            let message = reply.unwrap_err().to_string();
            assert!(message.contains("agent deletion denied") && !message.contains("private"));
        } else {
            assert_eq!(reply?, json!({"deletedCount":1,"agentIds":[id]}));
        }
        let read = owner.request("agent.get", args.clone()).await;
        assert_eq!(read.is_ok(), attempt == 0);
    }
    assert_eq!(
        *policy.0.lock().unwrap(),
        vec![json!({"id":id,"agentId":id,"workspaceId":ws}); 6]
    );
    daemon.stop(&mut owner).await
}
