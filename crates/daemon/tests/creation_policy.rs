//! Creation recovery cannot substitute a request key for fresh resource grants.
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
    time::Duration,
};
use tokio::time::timeout;

#[derive(Default)]
struct Policy {
    denied: Mutex<Option<(&'static str, String)>>,
}
impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, scope: &Value) -> Result<()> {
        if let Some((action, id)) = &*self.denied.lock().unwrap() {
            ensure!(
                method != *action || scope["id"].as_str() != Some(id.as_str()),
                "private denial reason"
            );
        }
        Ok(())
    }
}

async fn request(client: &mut Client, mut body: Value) -> Result<Value> {
    let id = uuid::Uuid::new_v4().to_string();
    body["requestId"] = json!(id);
    client.send_session(body).await?;
    timeout(Duration::from_secs(15), async {
        loop {
            let reply = client.recv().await?;
            if reply["message"]["payload"]["requestId"] == id {
                return Ok(reply["message"]["payload"].clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn creation_subscription_and_replay_need_current_workspace_and_agent_access() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let project = temp.path().join("project");
    fs::create_dir(&project)?;
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let body = json!({"type":"workspace.create.request","idempotencyKey":"registered",
        "source":{"kind":"directory","path":project},"subscribe":false,
        "agent":{"config":{"provider":"codex","title":"confidential conversation"}}});
    let result = request(&mut client, body.clone()).await?;
    assert!(result["error"].is_null());
    let query = json!({"type":"creation.subscribe.request","kind":"workspace",
        "idempotencyKey":"registered","subscribe":true});
    for (action, field) in [("workspace.get", "workspace"), ("agent.get", "agent")] {
        let id = result[field]["id"].as_str().unwrap().to_owned();
        *policy.denied.lock().unwrap() = Some((action, id));
        for request_body in [query.clone(), body.clone()] {
            let refused = request(&mut client, request_body).await?;
            assert!(refused["error"].is_string());
            assert!(refused["snapshot"].is_null() && refused["creation"].is_null());
            assert!(refused["subscriptionId"].is_null());
            assert!(!refused.to_string().contains("confidential"));
            assert!(!refused.to_string().contains("private denial reason"));
        }
        *policy.denied.lock().unwrap() = None;
        let restored = request(&mut client, query.clone()).await?;
        assert_eq!(restored["snapshot"], result["creation"]);
        assert!(restored["subscriptionId"].is_string());
    }
    daemon.stop(&mut client).await
}
