//! Project settings must be authorized on the registered root, never a client hint.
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
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

const READ: &str = "read_project_config_request";
const WRITE: &str = "write_project_config_request";

#[derive(Default)]
struct Policy {
    deny: Mutex<Option<&'static str>>,
    revoke_on_staging: Mutex<bool>,
    scopes: Mutex<Vec<Value>>,
}

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if matches!(method, READ | WRITE | "file.read" | "file.write") {
            self.scopes.lock().unwrap().push(input.clone());
        }
        if method == "file.write" && *self.revoke_on_staging.lock().unwrap() {
            let staging = fs::read_dir(input["cwd"].as_str().unwrap())?.any(|entry| {
                entry.is_ok_and(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(".pilsner-config-")
                })
            });
            ensure!(!staging, "private policy detail");
        }
        ensure!(
            Some(method) != *self.deny.lock().unwrap(),
            "private policy detail"
        );
        Ok(())
    }
}

async fn request(
    client: &mut Client,
    method: &str,
    root: &Path,
    revision: &Value,
) -> Result<Value> {
    let mut frame = json!({
        "type":method, "requestId":"test-settings", "repoRoot":root,
        "projectId":"spoofed", "cwd":"/spoofed", "workspaceId":"spoofed"
    });
    if method == WRITE {
        frame["config"] = json!({"edited":true});
        frame["expectedRevision"] = revision.clone();
    }
    client.send_session(frame).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frame = client.recv().await?;
            let payload = &frame["message"]["payload"];
            if payload["requestId"] == "test-settings" {
                return Ok(payload.clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn project_settings_require_live_registration_and_scoped_file_authority() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let home = base.join("host");
    let root = base.join("project");
    let other = base.join("unregistered");
    fs::create_dir(&root)?;
    fs::create_dir(&other)?;
    init_home(&home)?;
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
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(&url, Auth::Local(token)).await?;
    let w = client
        .request("workspace.create", json!({"cwd":root}))
        .await?;
    let config = root.join("pilsner.json");
    let original = r#"{"private":"fixture value"}"#;
    fs::write(&config, original)?;
    let snapshot = request(&mut client, READ, &root, &Value::Null).await?;
    assert_eq!(snapshot["config"]["private"], "fixture value");
    let revision = &snapshot["revision"];
    assert!(revision.is_object());
    for (method, denied) in [
        (READ, "project.list.request"),
        (READ, READ),
        (READ, "file.read"),
        (WRITE, "project.list.request"),
        (WRITE, WRITE),
        (WRITE, "file.read"),
        (WRITE, "file.write"),
    ] {
        *policy.deny.lock().unwrap() = Some(denied);
        let reply = request(&mut client, method, &root, revision).await?;
        assert_eq!(reply["code"], "access_denied", "{denied}: {reply}");
        assert!(!reply.to_string().contains("private"));
        assert_eq!(fs::read_to_string(&config)?, original);
    }
    *policy.deny.lock().unwrap() = None;
    *policy.revoke_on_staging.lock().unwrap() = true;
    let revoked = request(&mut client, WRITE, &root, revision).await?;
    assert_eq!(revoked["code"], "access_denied");
    assert_eq!(fs::read_to_string(&config)?, original);
    assert_eq!(fs::read_dir(&root)?.count(), 1, "staged file leaked");
    *policy.revoke_on_staging.lock().unwrap() = false;
    for scope in policy.scopes.lock().unwrap().iter() {
        assert_eq!(
            scope,
            &json!({"projectId":w["projectId"],"cwd":root,"repoRoot":root})
        );
    }
    for path in [&home, &base, &other] {
        let reply = request(&mut client, WRITE, path, &Value::Null).await?;
        assert_eq!(reply["error"]["code"], "project_not_found");
        assert!(!path.join("pilsner.json").exists());
    }
    client
        .request("workspace.archive", json!({"id":w["id"]}))
        .await?;
    for method in [READ, WRITE] {
        let reply = request(&mut client, method, &root, revision).await?;
        assert_eq!(reply["error"]["code"], "project_not_found");
    }
    assert_eq!(fs::read_to_string(&config)?, original);
    client
        .request("workspace.restore", json!({"id":w["id"]}))
        .await?;
    let saved = request(&mut client, WRITE, &root, revision).await?;
    assert_eq!(saved["ok"], true, "{saved}");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&config)?)?,
        json!({"edited":true})
    );
    daemon.stop(&mut client).await
}
