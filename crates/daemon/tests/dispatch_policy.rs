//! Exercise a policy change while the provider is awaiting a user decision.
#![cfg(unix)]
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use self::daemon_fixture::DaemonFixture;
use anyhow::{Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    serve_with_policy,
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

struct HostPolicy {
    allowed: AtomicBool,
    gate: &'static str,
}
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
        }
        if method == self.gate {
            if method == "agent.configure.effective" {
                ensure!(input["modeId"] == "audit", "missing effective mode");
            }
            ensure!(
                self.allowed.load(Ordering::SeqCst),
                "turn no longer permitted"
            );
        }
        Ok(())
    }
}

#[tokio::test]
async fn both_reload_protocols_require_the_same_policy_grant() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let home = directory.path().join("home");
    pilsner_daemon::init_home(&home)?;
    let config = home.join("config.json");
    fs::write(&config, r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(HostPolicy {
        allowed: AtomicBool::new(false),
        gate: "reload",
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
    fs::write(
        &config,
        r#"{"listen":"127.0.0.1:0","trustedWorkspaces":["new"]}"#,
    )?;
    assert!(
        client
            .request("reload", json!({"details":true}))
            .await
            .is_err()
    );
    client
        .send_session(json!({"type":"daemon.config.reload.request","requestId":"denied"}))
        .await?;
    let denial = timeout(Duration::from_secs(5), client.recv()).await??;
    assert_eq!(denial["message"]["type"], "rpc_error");
    let payload = &denial["message"]["payload"];
    assert_eq!(payload["requestId"], "denied");
    assert_eq!(payload["requestType"], "daemon.config.reload.request");
    assert_eq!(payload["code"], "access_denied");
    policy.allowed.store(true, Ordering::SeqCst);
    let report = client.request("reload", json!({"details":true})).await?;
    assert_eq!(report["appliedPaths"], json!(["trustedWorkspaces"]));
    daemon.stop(&mut client).await
}

#[tokio::test]
async fn accepted_prompt_is_held_when_turn_authority_changes() -> Result<()> {
    check_held_prompt("agent.turn").await
}

#[tokio::test]
async fn queued_mode_revocation_leaves_the_original_mode_and_holds_the_prompt() -> Result<()> {
    check_held_prompt("agent.configure.effective").await
}

#[derive(Default)]
struct ModePolicy(std::sync::Mutex<Vec<Value>>);

impl AccessPolicy for ModePolicy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if method == "agent.turn" {
            self.0.lock().unwrap().push(input["modeId"].clone());
        }
        Ok(())
    }
}

#[tokio::test]
async fn focused_mode_change_keeps_active_turn_authority_and_rebinds_next_turn() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let home = directory.path().join("home");
    pilsner_daemon::init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{"mock":{"adapter":"mock","probe":false,
            "modes":[{"id":"load-test","label":"Load test"},{"id":"approval-test","label":"Approval test"}]}}
        }))?,
    )?;
    let policy = Arc::new(ModePolicy::default());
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
    let agent = client
        .request(
            "agent.create",
            json!({
                "cwd":directory.path(),"provider":"mock","model":"one-minute-stream",
                "modeId":"approval-test","prompt":"Hold the first turn"
            }),
        )
        .await?;
    let id = &agent["id"];
    timeout(Duration::from_secs(5), async {
        while client.request("agent.get", json!({"id":id})).await?["status"] != "running" {
            sleep(Duration::from_millis(15)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    client.send_session(json!({
        "type":"set_agent_mode_request","requestId":"next-mode","agentId":id,"modeId":"load-test",
        "expectedProvider":"mock"
    })).await?;
    let response = timeout(Duration::from_secs(5), async {
        loop {
            let frame = client.recv().await?;
            if frame["message"]["type"] == "set_agent_mode_response" {
                break Ok::<_, anyhow::Error>(frame["message"]["payload"].clone());
            }
        }
    })
    .await??;
    assert_eq!(response["accepted"], true, "{response}");
    assert_eq!(response["notice"]["type"], "info");
    let current = client.request("agent.get", json!({"id":id})).await?;
    assert_eq!(current["status"], "running");
    assert_eq!(current["modeId"], "load-test");
    client.request("agent.stop", json!({"id":id})).await?;
    timeout(Duration::from_secs(5), async {
        while client.request("agent.get", json!({"id":id})).await?["status"] == "running" {
            sleep(Duration::from_millis(15)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    client
        .request(
            "agent.send",
            json!({"id":id,"prompt":"Start the next turn"}),
        )
        .await?;
    timeout(Duration::from_secs(5), async {
        while client.request("agent.get", json!({"id":id})).await?["status"] != "running" {
            sleep(Duration::from_millis(15)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert_eq!(
        *policy.0.lock().unwrap(),
        vec![json!("approval-test"), json!("load-test")]
    );
    client.request("agent.stop", json!({"id":id})).await?;
    daemon.stop(&mut client).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn provider_session_publication_waits_for_the_focused_mode_change() -> Result<()> {
    struct Gate {
        entered: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        resume: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl AccessPolicy for Gate {
        fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
            if method == "agent.configure.effective"
                && input["modeId"] == "plan"
                && let Some(entered) = self.entered.lock().unwrap().take()
            {
                entered
                    .send(())
                    .map_err(|()| anyhow::anyhow!("fixture closed"))?;
                self.resume
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))?;
            }
            Ok(())
        }
    }

    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    pilsner_daemon::init_home(&home)?;
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/dispatch_session_fixture.py");
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{"claude":{"command":"python3","args":["-B",fixture],
            "probe":false,"modes":[{"id":"default","label":"Default"},{"id":"plan","label":"Plan"}]}}
        }))?,
    )?;
    let (entered, editing) = tokio::sync::oneshot::channel();
    let (resume, resumed) = std::sync::mpsc::channel();
    let policy = Arc::new(Gate {
        entered: std::sync::Mutex::new(Some(entered)),
        resume: std::sync::Mutex::new(resumed),
    });
    let daemon =
        DaemonFixture::start(&home, serve_with_policy(home.clone(), None, None, policy)).await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut client = Client::connect(&url, Auth::Local(token.clone())).await?;
    let mut observer = Client::connect(&url, Auth::Local(token)).await?;
    let agent = client.request(
        "agent.create",
        json!({"cwd":dir.path(),"provider":"claude","modeId":"default","prompt":"Start a fixture turn"}),
    ).await?;
    let id = &agent["id"];
    let wait_marker = |name: &'static str| {
        let path = dir.path().join(name);
        timeout(Duration::from_secs(10), async move {
            while !path.exists() {
                sleep(Duration::from_millis(5)).await;
            }
        })
    };
    wait_marker("fixture-prompt-ready").await?;
    let before = observer.request("agent.get", json!({"id":id})).await?;
    assert_eq!(before["status"], "running");
    assert!(before["sessionId"].is_null());
    client
        .send_session(json!({
            "type":"set_agent_mode_request","requestId":"late-session-mode",
            "agentId":id,"modeId":"plan","expectedProvider":"claude"
        }))
        .await?;
    timeout(Duration::from_secs(5), editing).await??;
    fs::write(dir.path().join("fixture-emit-session"), "")?;
    wait_marker("fixture-session-sent").await?;
    // Give the independent provider event time to reach SQLite. Without
    // the shared dispatch lock, this can finish before the mode check.
    let early = timeout(Duration::from_millis(500), async {
        loop {
            let row = observer.request("agent.get", json!({"id":id})).await?;
            if row["sessionId"] == "late-session" {
                return Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    resume.send(())?;
    let response = timeout(Duration::from_secs(5), async {
        loop {
            let frame = client.recv().await?;
            if frame["message"]["payload"]["requestId"] == "late-session-mode" {
                break Ok::<_, anyhow::Error>(frame["message"]["payload"].clone());
            }
        }
    })
    .await??;
    assert_eq!(response["accepted"], true, "{response}");
    assert!(
        early.is_err(),
        "session published while the mode edit held the dispatch lock"
    );
    timeout(Duration::from_secs(5), async {
        loop {
            let row = observer.request("agent.get", json!({"id":id})).await?;
            if row["sessionId"] == "late-session" {
                assert_eq!(row["modeId"], "plan");
                break Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;
    fs::write(dir.path().join("fixture-complete-turn"), "")?;
    daemon.stop(&mut client).await
}

async fn check_held_prompt(gate: &'static str) -> Result<()> {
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
            "modes":[{"id":"audit","label":"Audit"}],
            "models":[{"id":"review-model","aliases":["review"]}],"defaultModel":"review"}}
        }))?,
    )?;
    let policy = Arc::new(HostPolicy {
        allowed: AtomicBool::new(true),
        gate,
    });
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let delay = Duration::from_millis(15);
    let ep = &daemon.endpoint;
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
    let receipt = if gate == "agent.turn" {
        client
            .request("agent.send", json!({"id":id,"prompt":"second"}))
            .await?
    } else {
        client.request("mcp.agent.send", json!({"args":{
            "agentId":id,"prompt":"second","sessionMode":"audit","activeTurnBehavior":"queue"
        }})).await?
    };
    policy.allowed.store(false, Ordering::SeqCst);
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
    let after = client.request("agent.get", json!({"id":id})).await?;
    assert_eq!(after["modeId"], agent["modeId"]);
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
    daemon.stop(&mut client).await
}

struct ResolvedPolicy(std::sync::Mutex<Option<String>>);

impl AccessPolicy for ResolvedPolicy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if matches!(method, "agent.status" | "agent.update") {
            let expected = self.0.lock().unwrap();
            ensure!(
                input["agentId"].as_str() == expected.as_deref(),
                "requires resolved agent ID"
            );
            ensure!(input["id"] == input["agentId"], "inconsistent agent IDs");
            ensure!(
                method != "agent.update" || input.get("settings").is_some(),
                "automation edits denied"
            );
        }
        if matches!(
            method,
            "agent.send" | "agent.stop" | "agent.archive" | "agent.close"
        ) {
            let expected = self.0.lock().unwrap();
            ensure!(
                input["id"].as_str() == expected.as_deref()
                    && input["id"] == input["agentId"]
                    && input["workspaceId"].is_string(),
                "requires resolved action target"
            );
            anyhow::bail!("agent action denied");
        }
        if method == "agent.configure.effective" {
            let expected = self.0.lock().unwrap();
            ensure!(input["id"].as_str() == expected.as_deref(), "wrong target");
            ensure!(
                input["provider"] == "codex"
                    && input["model"] == "restricted-model"
                    && input["thinkingOptionId"] == "medium",
                "expected resolved launch settings"
            );
            anyhow::bail!("effective model denied");
        }
        Ok(())
    }
}

#[tokio::test]
async fn automation_policy_uses_the_resolved_agent_id_before_editing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    pilsner_daemon::init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0",
            "providers":{"codex":{"models":[{"id":"restricted-model","aliases":["alias"]}]}}
        }))?,
    )?;
    let policy = Arc::new(ResolvedPolicy(std::sync::Mutex::new(None)));
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let endpoint = &daemon.endpoint;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client =
        Client::connect(&format!("ws://{}/ws", endpoint.listen), Auth::Local(token)).await?;
    let agent = client
        .request(
            "agent.create",
            json!({
                "cwd":dir.path(), "provider":"codex", "title":"Original agent",
            }),
        )
        .await?;
    let id = agent["id"].as_str().expect("agent ID");
    *policy.0.lock().unwrap() = Some(id.into());
    let prefix = &id[..16];
    let status = client
        .request("agent.status", json!({"agentId":prefix}))
        .await?;
    assert_eq!(status["snapshot"]["id"], id);
    let rejected = client
        .request(
            "agent.update",
            json!({"agentId":prefix,"name":"Never saved"}),
        )
        .await
        .unwrap_err();
    assert!(
        rejected.to_string().contains("automation edits denied"),
        "{rejected:#}"
    );
    let rejected = client
        .request(
            "agent.update",
            json!({"agentId":prefix,"name":"Partial","labels":{"state":"unexpected"},
                "settings":{"model":"alias","thinkingOptionId":"medium"}}),
        )
        .await
        .unwrap_err();
    assert!(
        rejected.to_string().contains("effective model denied"),
        "{rejected:#}"
    );
    for (action, args) in [
        (
            "agent.send.scoped",
            json!({"id":prefix,"prompt":"Must not be queued","activeTurnBehavior":"interrupt"}),
        ),
        (
            "mcp.agent.send",
            json!({"agentId":prefix,"prompt":"Must not be queued"}),
        ),
        ("mcp.agent.cancel", json!({"agentId":prefix})),
        ("mcp.agent.archive", json!({"agentId":prefix})),
        ("mcp.agent.close", json!({"agentId":prefix})),
    ] {
        let rejected = client
            .request(action, json!({"args":args}))
            .await
            .unwrap_err();
        assert!(
            rejected.to_string().contains("agent action denied"),
            "{rejected:#}"
        );
    }
    for method in ["agent.lifecycle.stop", "agent.lifecycle.archive"] {
        let rejected = client
            .request(method, json!({"args":{"id":prefix}}))
            .await
            .unwrap_err();
        assert!(
            rejected.to_string().contains("agent action denied"),
            "{rejected:#}"
        );
    }
    let pending = client.request("queue.list", json!({"id":id})).await?;
    assert_eq!(pending, json!([]));
    let record = client.request("agent.get", json!({"id":id})).await?;
    assert_eq!(record["title"], "Original agent");
    assert_eq!(record["status"], "idle");
    assert_eq!(record["archived"], false);
    assert!(record["model"].is_null());
    assert!(record["thinkingOptionId"].is_null());
    assert!(record["labels"].is_null());
    daemon.stop(&mut client).await
}
