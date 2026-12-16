//! Neither a remote visitor nor a denied owner may trigger a provider read.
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
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct ImportPolicy(Mutex<Vec<Value>>);

impl AccessPolicy for ImportPolicy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if method == "workspace.create" && input["newWorkspace"] == true {
            self.0.lock().unwrap().push(input.clone());
            anyhow::bail!("private workspace policy details");
        }
        if method == "agent.history.read" {
            self.0.lock().unwrap().push(input.clone());
            anyhow::bail!("private policy details");
        }
        Ok(())
    }
}

#[tokio::test]
async fn import_requires_local_authority_and_resolved_history_access() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let home = root.join("host");
    let checkout = root.join("checkout");
    fs::create_dir(&checkout)?;
    init_home(&home)?;
    let password = "synthetic-import-password";
    let password_file = home.join("fixture-password");
    fs::write(&password_file, password)?;
    let marker = root.join("unexpected-provider-launch");
    fs::write(
        home.join("config.json"),
        json!({
            "listen":"127.0.0.1:0", "passwordFile":password_file,
            "providers":{"codex":{"command":"/usr/bin/python3","probe":false,
                "args":["-B","-c","import pathlib,sys; pathlib.Path(sys.argv[1]).touch()",marker]}}
        })
        .to_string(),
    )?;
    let policy = Arc::new(ImportPolicy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut owner = Client::connect(
        &url,
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let mut visitor = Client::connect(&url, Auth::Password(password.into())).await?;
    assert_eq!(owner.info["features"]["importSessionWorkspaceScope"], true);
    assert!(
        visitor.info["features"]
            .get("importSessionWorkspaceScope")
            .is_none()
    );
    let workspace = owner
        .request("workspace.create", json!({"cwd":checkout}))
        .await?;
    let input = json!({"provider":"codex","sessionId":"local-fixture","cwd":checkout});
    let denied = visitor
        .request("agent.import", input.clone())
        .await
        .unwrap_err();
    ensure!(
        denied.to_string().contains("local owner"),
        "unexpected visitor error: {denied}"
    );
    assert!(policy.0.lock().unwrap().is_empty());
    let listing = json!({"cwd":checkout,"providers":["codex"],"query":"fixture-title"});
    let denied = visitor
        .request("agent.sessions", listing.clone())
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("local owner"));
    assert!(policy.0.lock().unwrap().is_empty());
    let denied = owner.request("agent.import", input).await.unwrap_err();
    assert!(denied.to_string().contains("Agent import denied"));
    assert!(!denied.to_string().contains("private policy details"));
    let denied = owner.request("agent.sessions", listing).await.unwrap_err();
    assert!(denied.to_string().contains("Session listing denied"));
    assert!(!denied.to_string().contains("private policy details"));
    let global = owner
        .request("agent.sessions", json!({"providers":["codex"]}))
        .await?;
    assert_eq!(global, json!({"entries":[]}));
    let fresh =
        json!({"provider":"codex","sessionId":"fresh-fixture","cwd":checkout,"newWorkspace":true});
    let denied = owner.request("agent.import", fresh).await.unwrap_err();
    assert!(denied.to_string().contains("Agent import denied"));
    assert!(
        !denied
            .to_string()
            .contains("private workspace policy details")
    );
    {
        let values = policy.0.lock().unwrap();
        assert_eq!(values.len(), 4);
        assert_eq!(values[0], values[1]);
        assert_eq!(values[1], values[2]);
        assert!(values[1].get("query").is_none());
        assert_eq!(values[0]["workspaceId"], workspace["id"]);
        assert_eq!(values[0]["provider"], "codex");
        assert_eq!(values[0]["cwd"], json!(checkout));
        assert!(values[0].get("sessionId").is_none());
        assert_eq!(values[3]["projectId"], workspace["projectId"]);
        assert!(values[3]["projectId"].is_string());
        assert_eq!(values[3]["newWorkspace"], true);
        assert_ne!(values[3]["workspaceId"], workspace["id"]);
    }
    assert!(!marker.exists());
    assert_eq!(
        owner.request("workspace.list", json!({})).await?,
        json!([workspace])
    );
    assert_eq!(owner.request("agent.list", json!({})).await?, json!([]));
    daemon.stop(&mut owner).await
}
