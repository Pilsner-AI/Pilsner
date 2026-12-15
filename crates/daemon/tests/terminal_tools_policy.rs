//! Verify terminal tool policy is evaluated against the worker's binding.
#![cfg(unix)]

use anyhow::{Context, Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    read_endpoint, serve_with_policy,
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
        ensure!(origin == Origin::Local, "expected local fixture owner");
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
    std::fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({"listen":"127.0.0.1:0","providers":providers}))?,
    )?;
    let policy = Arc::new(TerminalPolicy::default());
    let mut host = tokio::spawn(serve_with_policy(home.clone(), None, None, policy.clone()));
    let run = async {
        let endpoint = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(endpoint) = read_endpoint(&home) {
                    break endpoint;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let token = std::fs::read_to_string(home.join("runtime/local-credential"))?;
        let mut client =
            Client::connect(&format!("ws://{}/ws", endpoint.listen), Auth::Local(token)).await?;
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
        client.request("daemon.stop", json!({})).await?;
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if run.is_err() {
        host.abort();
    }
    if tokio::time::timeout(Duration::from_secs(5), &mut host)
        .await
        .is_err()
    {
        host.abort();
    }
    run
}
