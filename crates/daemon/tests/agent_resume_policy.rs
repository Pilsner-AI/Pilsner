//! Persistence handles cannot bypass checkout, agent, or timeline access.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_storage::{Agent, Store, Workspace};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct Policy(Mutex<Option<(&'static str, String, String)>>, AtomicBool);

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if let Some((denied, agent, workspace)) = &*self.0.lock().unwrap()
            && method == *denied
        {
            ensure!(
                input["agentId"] == *agent && input["workspaceId"] == *workspace,
                "policy received the wrong scope"
            );
            if method == "agent.history.read" {
                ensure!(
                    input["provider"] == "codex" && input["model"] == "fixture-model",
                    "history requires the saved provider and model"
                );
            }
            self.1.store(true, Ordering::SeqCst);
            anyhow::bail!("private review note");
        }
        Ok(())
    }
}

async fn exchange(client: &mut Client, payload: Value) -> Result<Value> {
    let id = payload["requestId"].clone();
    client.send_session(payload).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frame = client.recv().await?;
            let msg = &frame["message"];
            if frame["type"] == "session" && msg["payload"]["requestId"] == id {
                return Ok(msg.clone());
            }
        }
    })
    .await
    .context("waiting for agent lifecycle reply")?
}

#[tokio::test]
async fn known_resume_handles_require_current_agent_and_history_authority() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let home = root.join("home");
    let cwd = root.join("work");
    fs::create_dir(&cwd)?;
    init_home(&home)?;
    fs::create_dir_all(home.join("data"))?;
    fs::write(
        home.join("config.json"),
        r#"{"listen":"127.0.0.1:0","providers":{"claude":{"disabled":true},"codex":{"disabled":true},"copilot":{"disabled":true},"omp":{"disabled":true},"opencode":{"disabled":true},"pi":{"disabled":true}}}"#,
    )?;
    let (agent, workspace) = {
        let mut db = Store::open(&home.join("data/pilsner.db"))?;
        let cwd = cwd.to_str().context("fixture path")?.to_owned();
        let project = db.register(&cwd, "Fixture", false)?;
        let workspace = db.create_workspace(
            "seed-workspace",
            Workspace {
                id: String::new(),
                project_id: project.id,
                name: "Fixture".into(),
                cwd,
                kind: "directory".into(),
                archived: false,
                background: false,
            },
        )?;
        let candidate: Agent = serde_json::from_value(json!({
            "id":"","workspaceId":workspace.id,"provider":"codex","model":"fixture-model","title":"Fixture agent",
            "status":"idle","background":false,"archived":false,"created":"2026-01-01T00:00:00Z",
            "updated":"2026-01-01T00:00:00Z"
        }))?;
        let (agent, _) = db.create_agent("seed-agent", candidate, None)?;
        db.record(
            &agent.id,
            "session_started",
            json!({"session_id":"fixture-private-native-handle"}),
        )?;
        db.record(&agent.id, "completed", json!({}))?;
        db.archive_agent(&agent.id, true)?;
        (agent.id, workspace.id)
    };
    let policy = Arc::new(Policy::default());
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
    let resume = |id, handle| {
        json!({"type":"resume_agent_request","requestId":id,
        "handle":{"provider":"codex","sessionId":handle}})
    };
    let missing = exchange(&mut client, resume("missing", "unknown")).await?;
    assert_eq!(missing["payload"]["code"], "agent_resume_failed");
    for denied in [
        "resume_agent_request",
        "agent.get",
        "agent.history.read",
        "fetch_agent_timeline_request",
        "agent.restore",
    ] {
        *policy.0.lock().unwrap() = Some((denied, agent.clone(), workspace.clone()));
        let receipt = exchange(
            &mut client,
            resume("denied", "fixture-private-native-handle"),
        )
        .await?;
        assert_eq!(receipt["type"], missing["type"]);
        assert_eq!(receipt["payload"]["error"], missing["payload"]["error"]);
        assert_eq!(receipt["payload"]["code"], missing["payload"]["code"]);
        assert!(!receipt.to_string().contains("private"));
        assert!(
            policy.1.swap(false, Ordering::SeqCst),
            "missing resolved {denied} check"
        );
    }
    *policy.0.lock().unwrap() = None;
    let receipt = exchange(
        &mut client,
        resume("allowed", "fixture-private-native-handle"),
    )
    .await?;
    assert_eq!(receipt["payload"]["status"], "agent_resumed");
    assert_eq!(receipt["payload"]["agentId"], agent);
    assert!(receipt["payload"]["agent"]["archivedAt"].is_null());
    *policy.0.lock().unwrap() = Some(("agent.stop", agent.clone(), workspace));
    let refused = exchange(
        &mut client,
        json!({"type":"cancel_agent_request","agentId":agent,"requestId":"cancel"}),
    )
    .await?;
    assert_eq!(refused["type"], "cancel_agent_response");
    assert!(refused["payload"]["agent"].is_null());
    assert!(refused["payload"]["error"].is_string());
    assert!(!refused.to_string().contains("private"));
    assert!(
        policy.1.swap(false, Ordering::SeqCst),
        "missing resolved stop check"
    );
    daemon.stop(&mut client).await
}
