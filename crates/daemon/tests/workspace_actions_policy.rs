//! Workspace MCP aliases must check the actual resource before mutating it.
use anyhow::{Context, Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    read_endpoint, serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct Policy {
    forbidden: Mutex<Option<&'static str>>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, _: Option<&str>, method: &str, args: &Value) -> Result<()> {
        ensure!(origin == Origin::Local, "expected local fixture owner");
        if matches!(
            method,
            "workspace.create" | "workspace.archive" | "worktree.create"
        ) {
            self.calls
                .lock()
                .unwrap()
                .push((method.into(), args.clone()));
        }
        ensure!(
            Some(method) != *self.forbidden.lock().unwrap(),
            "workspace operation denied"
        );
        Ok(())
    }
}

#[tokio::test]
async fn workspace_aliases_authorize_resolved_paths_before_side_effects() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    let directory = fixture.path().join("checkout");
    std::fs::create_dir(&directory)?;
    pilsner_daemon::init_home(&home)?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    std::fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({"listen":"127.0.0.1:0","providers":providers}))?,
    )?;
    let policy = Arc::new(Policy::default());
    let host = tokio::spawn(serve_with_policy(home.clone(), None, None, policy.clone()));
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
        let create = json!({"args":{"path":directory,"isolation":"local"}});
        *policy.forbidden.lock().unwrap() = Some("workspace.create");
        ensure!(
            client
                .request("mcp.workspace.create", create.clone())
                .await
                .is_err(),
            "denied creation succeeded"
        );
        ensure!(
            client.request("project.list", json!({})).await? == json!([]),
            "denial registered a project"
        );
        let calls = policy.calls.lock().unwrap().clone();
        ensure!(
            calls.first().is_some_and(|(method, args)| {
                method == "workspace.create" && args["cwd"] == json!(directory)
            }),
            "creation policy did not receive canonical directory"
        );
        *policy.forbidden.lock().unwrap() = None;
        let w = client.request("mcp.workspace.create", create).await?;
        let id = w["workspaceId"]
            .as_str()
            .context("fixture workspace missing")?;
        let archive = json!({"args":{"workspaceId":id}});
        *policy.forbidden.lock().unwrap() = Some("workspace.archive");
        ensure!(
            client
                .request("mcp.workspace.archive", archive.clone())
                .await
                .is_err(),
            "denied archive succeeded"
        );
        let calls = policy.calls.lock().unwrap().clone();
        ensure!(
            calls.last().is_some_and(|(method, args)| {
                method == "workspace.archive"
                    && args["id"] == id
                    && args["workspaceId"] == id
                    && args["projectId"] == w["projectId"]
                    && args["cwd"] == json!(directory)
            }),
            "archive policy did not receive resolved workspace"
        );
        ensure!(
            client
                .request("workspace.list", json!({}))
                .await?
                .as_array()
                .is_some_and(|l| l.len() == 1),
            "denial hid workspace"
        );
        *policy.forbidden.lock().unwrap() = None;
        ensure!(
            client.request("mcp.workspace.archive", archive).await?
                == json!({
                    "workspaceId":id,"archivedAgentIds":[],"removedDirectory":false
                }),
            "allowed archive failed"
        );
        ensure!(directory.exists(), "archive removed local directory");
        client.request("daemon.stop", json!({})).await?;
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if run.is_err() {
        host.abort();
    }
    run?;
    tokio::time::timeout(Duration::from_secs(5), host).await???;
    Ok(())
}
