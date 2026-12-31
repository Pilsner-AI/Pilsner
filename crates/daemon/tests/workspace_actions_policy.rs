//! Workspace MCP aliases must check the actual resource before mutating it.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use self::daemon_fixture::DaemonFixture;
use anyhow::{Context, Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    serve_with_policy,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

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
            "workspace.create" | "workspace.archive" | "worktree.create" | "git.fetch"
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
    // A marker suffices for registration. Refusal must precede any Git call.
    std::fs::create_dir(directory.join(".git"))?;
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
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let endpoint = &daemon.endpoint;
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
    *policy.forbidden.lock().unwrap() = Some("git.fetch");
    let change = json!({"workspace":id,"args":{
        "isolation":"worktree", "mode":"checkout-pr", "prNumber":23, "forge":"github"
    }});
    let refusal = client
        .request("mcp.workspace.create", change)
        .await
        .unwrap_err();
    ensure!(
        refusal.to_string().contains("workspace operation denied"),
        "wrong refusal: {refusal}"
    );
    ensure!(
        policy
            .calls
            .lock()
            .unwrap()
            .last()
            .is_some_and(|(method, args)| {
                method == "git.fetch"
                    && args["cwd"] == json!(directory)
                    && args["projectId"] == w["projectId"]
                    && args["source"]["checkoutSource"]["number"] == 23
            }),
        "fetch authorization did not receive the selected change and registered project"
    );
    ensure!(
        std::fs::read_dir(home.join("worktrees"))?.next().is_none(),
        "denied checkout left a worktree reservation"
    );
    *policy.forbidden.lock().unwrap() = Some("worktree.create");
    let scheduled = json!({
        "workspaceId":id,"background":true,"provider":"codex",
        "scheduleRun":{"archiveOnFinish":false,"isolation":"worktree"},
        "prompt":"scheduled review","title":"Review"
    });
    let refusal = client
        .request_keyed("agent.create", scheduled, "automation-denied-checkout")
        .await
        .unwrap_err();
    ensure!(
        refusal.to_string().contains("workspace operation denied"),
        "wrong schedule refusal: {refusal}"
    );
    ensure!(
        policy
            .calls
            .lock()
            .unwrap()
            .last()
            .is_some_and(|(method, args)| {
                method == "worktree.create"
                    && args["cwd"] == json!(directory)
                    && args["projectId"] == w["projectId"]
                    && args["source"]["cwd"] == json!(directory)
                    && args["source"]["action"] == "branch-off"
            }),
        "scheduled checkout was not authorized on the registered project"
    );
    ensure!(
        std::fs::read_dir(home.join("worktrees"))?.next().is_none(),
        "denied scheduled checkout reached Git"
    );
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

    let scoped_archive = json!({"workspace":id,"args":{"workspaceId":id}});
    let calls_before = policy.calls.lock().unwrap().len();
    let refusal = client
        .request("workspace.archive.scoped", scoped_archive)
        .await
        .unwrap_err();
    ensure!(
        refusal.to_string().contains("workspace operation denied"),
        "wrong scoped archive refusal: {refusal}"
    );
    let calls = policy.calls.lock().unwrap().clone();
    ensure!(
        calls.len() == calls_before + 1
            && calls.last().is_some_and(|(method, args)| {
                method == "workspace.archive"
                    && args["workspaceId"] == id
                    && args["projectId"] == w["projectId"]
                    && args["cwd"] == json!(directory)
            }),
        "CLI archive policy did not receive the resolved workspace"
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
    daemon.stop(&mut client).await
}

#[cfg(unix)]
#[tokio::test]
async fn folder_workspace_restores_only_its_recorded_directory() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let folder = root.path().join("chosen");
    let neighbor = root.path().join("neighbor");
    let original = root.path().join("original");
    for path in [&folder, &neighbor] {
        std::fs::create_dir(path)?;
    }
    std::fs::write(folder.join("keep.txt"), b"workspace file")?;
    std::fs::write(neighbor.join("keep.txt"), b"neighbor file")?;
    pilsner_daemon::init_home(&home)?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    std::fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({"listen":"127.0.0.1:0","providers":providers}))?,
    )?;
    let daemon =
        DaemonFixture::start(&home, pilsner_daemon::serve(home.clone(), None, None)).await?;
    let token = std::fs::read_to_string(home.join("runtime/local-credential"))?;
    let connect = |listen: String, token| async move {
        Client::connect(&format!("ws://{listen}/ws"), Auth::Local(token)).await
    };
    let server_id = daemon.endpoint.server_id.clone();
    let mut client = connect(daemon.endpoint.listen.clone(), token).await?;
    // A Git marker must not relax separation or permit registration via project.create.
    std::fs::create_dir(root.path().join(".git"))?;
    for method in ["workspace.create", "project.create"] {
        for path in [root.path(), &home, &home.join("data")] {
            let error = client
                .request(method, json!({"cwd":path}))
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("overlaps private host state"),
                "{error}"
            );
        }
    }
    assert_eq!(client.request("project.list", json!({})).await?, json!([]));

    let workspace = client
        .request("workspace.create", json!({"cwd":folder}))
        .await?;
    let id = &workspace["id"];
    assert_eq!(workspace["cwd"], json!(folder));
    assert_eq!(workspace["kind"], "directory");
    let error = client
        .request("tunnel.open", json!({"workspaceId":id,"profile":"fixture"}))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("workspace is not trusted"),
        "{error}"
    );
    let renamed = client
        .request(
            "workspace.rename",
            json!({"workspaceId":id,"title":"Renamed folder"}),
        )
        .await?;
    assert_eq!(renamed["title"], "Renamed folder");
    let archived = client
        .request("workspace.archive", json!({"id":id}))
        .await?;
    assert_eq!(archived["archived"], true);
    assert_eq!(std::fs::read(folder.join("keep.txt"))?, b"workspace file");
    daemon.stop(&mut client).await?;

    std::fs::rename(&folder, &original)?;
    std::os::unix::fs::symlink(&neighbor, &folder)?;
    let daemon =
        DaemonFixture::start(&home, pilsner_daemon::serve(home.clone(), None, None)).await?;
    assert_eq!(daemon.endpoint.server_id, server_id);
    let token = std::fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = connect(daemon.endpoint.listen.clone(), token).await?;
    let error = client
        .request("workspace.restore", json!({"id":id}))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("resolves to a different path"),
        "{error}"
    );
    let saved = client.request("workspace.get", json!({"id":id})).await?;
    assert_eq!(saved["archived"], true);
    assert_eq!(saved["cwd"], json!(folder));
    assert_eq!(saved["title"], "Renamed folder");

    std::fs::remove_file(&folder)?;
    std::fs::rename(&original, &folder)?;
    let restored = client
        .request("workspace.restore", json!({"id":id}))
        .await?;
    assert_eq!(restored["archived"], false);
    let reopened = client.request("workspace.get", json!({"id":id})).await?;
    assert_eq!(reopened["id"], *id);
    assert_eq!(reopened["cwd"], json!(folder));
    assert_eq!(reopened["title"], "Renamed folder");
    assert_eq!(std::fs::read(folder.join("keep.txt"))?, b"workspace file");
    assert_eq!(std::fs::read(neighbor.join("keep.txt"))?, b"neighbor file");
    daemon.stop(&mut client).await
}
