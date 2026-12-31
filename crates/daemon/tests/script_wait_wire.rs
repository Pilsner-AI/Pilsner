//! Verify a socket can wait for a real PTY result without granting terminal access.
#![cfg(unix)]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    serve_with_policy,
};
use pilsner_terminal::{CreateTerminal, TerminalClient, WorkerDescriptor};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct Policy(AtomicBool, tokio::sync::Notify);

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if method == "terminal.capture" && input["scriptName"] == "check" {
            self.1.notify_waiters();
        }
        ensure!(
            !(method == "terminal.capture"
                && input["workspaceId"].is_string()
                && self.0.load(Ordering::SeqCst)),
            "terminal workspace denied"
        );
        Ok(())
    }
}

async fn correlated(client: &mut Client, id: &str) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let frame = client.recv().await?;
            if frame["message"]["payload"]["requestId"] == id {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn exact_script_wait_is_authorized_nonblocking_and_does_not_launch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    std::fs::create_dir(&project)?;
    pilsner_daemon::init_home(&home)?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    std::fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":providers
        }))?,
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let token = std::fs::read_to_string(home.join("runtime/local-credential"))?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut client = Client::connect(&url, Auth::Local(token.clone())).await?;
    assert_eq!(client.info["features"]["workspaceScriptWait"], true);
    let workspace = client
        .request("workspace.create", json!({"cwd":project}))
        .await?;
    let workspace = workspace["id"]
        .as_str()
        .context("fixture workspace missing")?;
    let other = client
        .request("workspace.create", json!({"cwd":project}))
        .await?;
    let other = other["id"].as_str().context("fixture workspace missing")?;
    let record = home.join("runtime/worker.json");
    let mut args = json!({"workspaceId":workspace,"scriptName":"check",
        "terminalId":"6ea9d3aa-e25a-42d1-966c-549a1edf1693"});
    assert_eq!(
        client.request("script.wait", args.clone()).await?["result"],
        json!({"status":"unavailable","reason":"workerUnavailable"})
    );
    assert!(!record.exists());

    let (stop, stopped) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn({
        let record = record.clone();
        async move {
            pilsner_terminal::serve_worker(&record, async {
                let _ = stopped.await;
            })
            .await
        }
    });
    let result = async {
        let descriptor = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(descriptor) = WorkerDescriptor::read(&record) { break descriptor; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await?;
        let terminal = TerminalClient::connect(descriptor).await?;
        let run = terminal.start_script(workspace, "check", None, CreateTerminal {
            default_colors: None, cwd: project.clone(), program: "/bin/sh".into(),
            args: vec!["-c".into(),"while [ ! -f done ]; do sleep 0.05; done; printf 'fixture output\n'; exit 9".into()],
            env: Default::default(), rows: 24, cols: 80,
        }).await?;
        args["terminalId"] = json!(run.terminal_id);
        let mut wrong = args.clone();
        wrong["workspaceId"] = json!(other);
        assert_eq!(client.request("script.wait", wrong).await?["result"],
            json!({"status":"unavailable","reason":"notFound"}));
        args["timeoutMs"] = json!(5001);
        assert!(client.request("script.wait", args.clone()).await.is_err());
        args.as_object_mut().unwrap().remove("timeoutMs");

        let scoped_capture = json!({"workspace":workspace,"args":{"terminalId":run.terminal_id,"scrollback":true}});
        policy.0.store(true, Ordering::SeqCst);
        let error = client.request("script.wait", args.clone()).await.unwrap_err();
        assert!(error.to_string().contains("terminal workspace denied"));
        assert!(client.request("cli.terminal.capture", scoped_capture.clone()).await.is_err());
        assert!(client.request("terminal.capture", json!({"id":run.terminal_id})).await.is_err());
        policy.0.store(false, Ordering::SeqCst);

        let mut native = args.clone();
        native["type"] = json!("workspace.script.wait.request");
        native["requestId"] = json!("revoked");
        native["timeoutMs"] = json!(5000);
        let admitted = policy.1.notified();
        client.send_session(native.clone()).await?;
        tokio::time::timeout(Duration::from_secs(2), admitted).await?;
        client.send_session(json!({"type":"ping","requestId":"fast-ping"})).await?;
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), correlated(&mut client, "fast-ping")).await??["type"], "pong");
        policy.0.store(true, Ordering::SeqCst);
        std::fs::write(project.join("done"), "")?;
        let denied = correlated(&mut client, "revoked").await?;
        assert_eq!(denied["type"], "error");
        assert!(denied["payload"].get("result").is_none());
        assert_eq!(denied["payload"]["error"], "terminal workspace denied");
        policy.0.store(false, Ordering::SeqCst);
        native["requestId"] = json!("wait");
        client.send_session(native).await?;
        let reply = correlated(&mut client, "wait").await?;
        assert_eq!(reply["type"], "workspace.script.wait.response");
        assert_eq!(reply["payload"]["terminalId"], run.terminal_id);
        assert_eq!(reply["payload"]["result"], json!({"status":"exited","exitCode":9}));

        let mut reconnected = Client::connect(&url, Auth::Local(token)).await?;
        assert_eq!(reconnected.request("script.wait", args.clone()).await?["result"],
            json!({"status":"exited","exitCode":9}));
        let captured = reconnected.request("cli.terminal.capture", scoped_capture).await?;
        assert!(captured["lines"].as_array().unwrap().iter().any(|line| line == "fixture output"));
        terminal.close(&run.terminal_id).await?;
        assert_eq!(reconnected.request("script.wait", args.clone()).await?["result"],
            json!({"status":"unavailable","reason":"notFound"}));
        Ok::<_, anyhow::Error>(())
    }.await;
    let _ = stop.send(());
    worker.await??;
    result?;
    assert_eq!(
        client.request("script.wait", args).await?["result"],
        json!({"status":"unavailable","reason":"workerUnavailable"})
    );
    assert!(!record.exists());
    daemon.stop(&mut client).await
}
