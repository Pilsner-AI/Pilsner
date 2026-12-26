//! Verify terminal tool policy is evaluated against the worker's binding.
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
use pilsner_terminal::{CreateTerminal, TerminalClient, WorkerDescriptor};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct TerminalPolicy {
    denied: Mutex<String>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl AccessPolicy for TerminalPolicy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        ensure!(
            matches!(origin, Origin::Local | Origin::Password),
            "unknown fixture origin"
        );
        if method.starts_with("terminal.") {
            self.calls
                .lock()
                .unwrap()
                .push((method.into(), input.clone()));
            if let Some(id) = input["workspaceId"].as_str() {
                ensure!(
                    id != *self.denied.lock().unwrap(),
                    "terminal workspace denied"
                );
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn terminal_operations_authorize_resolved_workspace_and_id() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let workspace = dir.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    pilsner_daemon::init_home(&home)?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    let password = "terminal-policy-fixture";
    let password_file = home.join("fixture-password");
    std::fs::write(&password_file, password)?;
    std::fs::write(
        home.join("config.json"),
        serde_json::to_vec(
            &json!({"listen":"127.0.0.1:0","providers":providers,"passwordFile":password_file}),
        )?,
    )?;
    let policy = Arc::new(TerminalPolicy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let endpoint = &daemon.endpoint;
    let token = std::fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client =
        Client::connect(&format!("ws://{}/ws", endpoint.listen), Auth::Local(token)).await?;
    let mut remote = Client::connect(
        &format!("ws://{}/ws", endpoint.listen),
        Auth::Password(password.into()),
    )
    .await?;
    assert_eq!(remote.info["features"]["pilsnerTerminalCommands"], true);
    assert_eq!(remote.info["features"]["usageSources"], true);
    let ws = client
        .request("workspace.create", json!({"cwd":workspace}))
        .await?;
    let ws = ws["id"].as_str().context("missing fixture workspace ID")?;
    let record = home.join("runtime/worker.json");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(async move {
        pilsner_terminal::serve_worker(&record, async {
            let _ = stopped.await;
        })
        .await
    });
    let result = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !home.join("runtime/worker.json").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        *policy.denied.lock().unwrap() = ws.into();
        let worker =
            TerminalClient::connect(WorkerDescriptor::read(&home.join("runtime/worker.json"))?)
                .await?;
        let create = json!({"workspace":ws,"args":{}});
        assert!(
            remote
                .request("cli.terminal.create", create.clone())
                .await
                .is_err()
        );
        ensure!(
            client.request("mcp.terminal.create", create).await.is_err(),
            "denied create ran"
        );
        ensure!(
            worker.list().await?.is_empty(),
            "denied launch created a PTY"
        );
        let terminal = worker
            .create_bound(
                CreateTerminal {
                    default_colors: None,
                    cwd: workspace.clone(),
                    program: "/bin/sh".into(),
                    args: vec!["-i".into()],
                    env: [
                        ("HOME".into(), home.to_string_lossy().into_owned()),
                        ("ENV".into(), "/dev/null".into()),
                    ]
                    .into(),
                    rows: 24,
                    cols: 80,
                },
                ws,
                None,
            )
            .await?;
        let id = &terminal.id;
        let args = json!({"args":{"terminalId":id}});
        assert_eq!(
            remote
                .request("cli.terminal.list", json!({"args":{"all":true}}))
                .await?,
            json!({"terminals":[]})
        );
        for action in [
            "cli.terminal.capture",
            "cli.terminal.kill",
            "cli.terminal.keys",
        ] {
            let mut input = args.clone();
            if action == "cli.terminal.keys" {
                input["args"]["keys"] = json!("x");
            }
            let denied = remote.request(action, input).await.unwrap_err();
            assert!(
                denied.to_string().contains("terminal workspace denied"),
                "{denied:#}"
            );
        }
        let listed = client
            .request("mcp.terminal.list", json!({"args":{"all":true}}))
            .await?;
        ensure!(
            listed == json!({"terminals":[]}),
            "denied terminal leaked in list"
        );
        ensure!(
            client
                .request("mcp.terminal.capture", args.clone())
                .await
                .is_err(),
            "denied capture ran"
        );
        ensure!(
            client
                .request("mcp.terminal.kill", args.clone())
                .await
                .is_err(),
            "denied kill ran"
        );
        {
            let calls = policy.calls.lock().unwrap();
            for method in ["terminal.capture", "terminal.close"] {
                let input = &calls
                    .iter()
                    .find(|(name, _)| name == method)
                    .context("missing terminal authorization")?
                    .1;
                ensure!(
                    *input == json!({"workspaceId":ws,"cwd":workspace,"id":id,"terminalId":id}),
                    "policy did not receive the terminal's resolved binding"
                );
            }
        }
        policy.denied.lock().unwrap().clear();
        let query = json!({"workspace":ws,"args":{"all":true}});
        let listed = remote.request("cli.terminal.list", query.clone()).await?;
        assert_eq!(listed["terminals"][0]["workspaceId"], ws);
        assert_eq!(listed["terminals"][0]["id"], *id);
        assert!(
            remote
                .request("mcp.terminal.list", query.clone())
                .await
                .is_err()
        );
        let local = client.request("mcp.terminal.list", query).await?;
        assert_eq!(local["terminals"][0]["id"], *id);
        assert!(local["terminals"][0].get("workspaceId").is_none());
        ensure!(
            client.request("mcp.terminal.kill", args).await? == json!({"success":true}),
            "authorized terminal close failed"
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let _ = stop.send(());
    worker.await??;
    result?;
    daemon.stop(&mut client).await
}
