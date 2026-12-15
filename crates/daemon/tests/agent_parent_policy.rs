#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    serve_with_policy,
};
use pilsner_storage::{Agent, Store, Workspace};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

struct DetachPolicy {
    child: String,
    workspace: String,
    allow: AtomicBool,
}

impl AccessPolicy for DetachPolicy {
    fn authorize(&self, origin: Origin, _: Option<&str>, method: &str, args: &Value) -> Result<()> {
        ensure!(origin == Origin::Local, "expected local test owner");
        if method == "agent.detach.request" {
            ensure!(
                args["id"] == self.child
                    && args["agentId"] == self.child
                    && args["workspaceId"] == self.workspace,
                "policy needs resolved child workspace"
            );
            ensure!(
                self.allow.load(Ordering::SeqCst),
                "parent detach denied by policy"
            );
        }
        Ok(())
    }
}

async fn detach(client: &mut Client, agent: &str, id: &str) -> Result<Value> {
    client
        .send_session(json!({"type":"agent.detach.request","agentId":agent,"requestId":id}))
        .await?;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            if message["payload"]["requestId"] == id {
                assert_eq!(message["type"], "agent.detach.response");
                return Ok(message["payload"].clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn detach_authorizes_resolved_child_and_does_not_change_other_state() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    pilsner_daemon::init_home(&home)?;
    fs::write(home.join("config.json"), b"{\"listen\":\"127.0.0.1:0\"}")?;
    let cwd = dir.path().to_str().unwrap();
    let (parent, child, workspace) = {
        let mut db = Store::open(&home.join("data/pilsner.db"))?;
        let (project, _) = db.register_project(cwd, "fixture", false)?;
        let workspace = db.create_workspace(
            "workspace",
            Workspace {
                id: "".into(),
                project_id: project.id,
                name: "fixture".into(),
                cwd: cwd.into(),
                kind: "directory".into(),
                archived: false,
                background: false,
            },
        )?;
        let mut draft: Agent = serde_json::from_value(json!({
            "id":"","workspaceId":workspace.id,"provider":"codex","title":"Parent fixture",
            "status":"idle","background":false,"archived":false,"created":"","updated":"",
        }))?;
        let (parent, _) = db.create_agent("parent", draft.clone(), None)?;
        draft.parent_id = Some(parent.id.clone());
        draft.title = "Child fixture".into();
        draft
            .labels
            .insert("paseo.open-agent-tab.fixture".into(), "true".into());
        draft.labels.insert("fixture-label".into(), "safe".into());
        let (child, _) = db.create_agent("child", draft, None)?;
        (parent, child, workspace)
    };
    let policy = Arc::new(DetachPolicy {
        child: child.id.clone(),
        workspace: workspace.id.clone(),
        allow: AtomicBool::new(false),
    });
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(token),
    )
    .await?;

    let unsuccessful = detach(&mut client, &child.id, "denied").await?;
    assert_eq!(unsuccessful["accepted"], false);
    assert_eq!(unsuccessful["error"], "parent detach denied by policy");
    assert_eq!(
        client.request("agent.get", json!({"id":child.id})).await?["parentId"],
        parent.id
    );
    policy.allow.store(true, Ordering::SeqCst);
    assert_eq!(
        detach(&mut client, &child.id[..8], "prefix").await?["accepted"],
        false
    );
    assert_eq!(
        detach(&mut client, &child.id, "first").await?["accepted"],
        true
    );
    let after = client.request("agent.get", json!({"id":child.id})).await?;
    assert!(after["parentId"].is_null());
    assert_eq!(after["labels"], json!({"fixture-label":"safe"}));
    assert_eq!(after["workspaceId"], workspace.id);
    assert_eq!(after["status"], "idle");
    assert_eq!(
        detach(&mut client, &child.id, "again").await?["accepted"],
        true
    );
    assert_eq!(
        after,
        client.request("agent.get", json!({"id":child.id})).await?
    );
    daemon.stop(&mut client).await
}
