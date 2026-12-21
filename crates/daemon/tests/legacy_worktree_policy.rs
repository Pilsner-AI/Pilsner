//! Legacy routes authorize registered worktrees and preserve their files.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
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
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;

const CREATE: &str = "create_paseo_worktree";
const LIST: &str = "paseo_worktree_list";
const ARCHIVE: &str = "paseo_worktree_archive";
const PRIVATE: &str = "private policy refusal";

#[derive(Default)]
struct Policy(Mutex<(Option<&'static str>, Option<String>)>);

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, action: &str, input: &Value) -> Result<()> {
        let rule = self.0.lock().unwrap();
        if rule.0 == Some(action)
            && rule
                .1
                .as_deref()
                .is_none_or(|id| input["workspaceId"] == id)
        {
            anyhow::bail!("{PRIVATE}");
        }
        Ok(())
    }
}

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "fixture git command failed: {args:?}"
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().into())
}

async fn request(client: &mut Client, action: &str, key: &str, mut args: Value) -> Result<Value> {
    args["type"] = json!(format!("{action}_request"));
    args["requestId"] = json!(key);
    client.send_session(args).await?;
    timeout(Duration::from_secs(20), async {
        loop {
            let event = client.recv().await?;
            let message = &event["message"];
            let payload = &message["payload"];
            if payload["requestId"] == key {
                assert_eq!(message["type"], format!("{action}_response"), "{message}");
                assert!(!payload.to_string().contains(PRIVATE), "{payload}");
                return Ok(payload.clone());
            }
        }
    })
    .await
    .context("waiting for correlated worktree reply")?
}

#[tokio::test]
async fn legacy_lifecycle_checks_resolved_grants_and_replays_without_disk_deletion() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let root = temp.path().join("root");
    let other = temp.path().join("other");
    for path in [&root, &other] {
        fs::create_dir(path)?;
        git(path, &["init", "-q", "-b", "main"])?;
        fs::write(path.join("fixture"), "original\n")?;
        git(path, &["add", "fixture"])?;
        git(
            path,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                "base",
            ],
        )?;
    }
    init_home(&home)?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({"listen":"127.0.0.1:0","providers":providers}))?,
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let source = client
        .request("workspace.create", json!({"cwd":root}))
        .await?;
    let project = source["projectId"].as_str().context("missing project")?;
    let args = json!({
        "cwd":root,"projectId":project,"action":"branch-off","refName":"refs/heads/main",
        "worktreeSlug":"legacy-fixture","firstAgentContext":{"prompt":"Do not start an agent","attachments":[]},
    });

    let mut wrong = args.clone();
    wrong["cwd"] = json!(other);
    assert!(request(&mut client, CREATE, "unregistered", wrong).await?["workspace"].is_null());
    *policy.0.lock().unwrap() = (Some("worktree.create"), None);
    let denied = request(&mut client, CREATE, "create", args.clone()).await?;
    assert_eq!(denied["errorCode"], "NOT_ALLOWED");
    assert!(fs::read_dir(home.join("worktrees"))?.next().is_none());
    *policy.0.lock().unwrap() = (None, None);
    let first = request(&mut client, CREATE, "create", args.clone()).await?;
    assert!(first["error"].is_null(), "{first}");
    let workspace = &first["workspace"];
    let id = workspace["id"]
        .as_str()
        .context("missing managed workspace")?;
    let cwd = workspace["workspaceDirectory"]
        .as_str()
        .context("missing worktree cwd")?;
    let path = Path::new(cwd);
    assert!(path.starts_with(home.join("worktrees")));
    assert_eq!(
        request(&mut client, CREATE, "create", args.clone()).await?["workspace"]["id"],
        id
    );
    let mut changed = args;
    changed["worktreeSlug"] = json!("other-slug");
    assert!(request(&mut client, CREATE, "create", changed).await?["workspace"].is_null());

    let listing = request(&mut client, LIST, "list", json!({"repoRoot":root})).await?;
    let rows = listing["worktrees"].as_array().context("invalid list")?;
    assert_eq!(rows.len(), 1, "{listing}");
    assert_eq!(rows[0]["worktreePath"], cwd);
    assert_eq!(rows[0]["branchName"], "legacy-fixture");
    assert_eq!(rows[0]["head"], git(&root, &["rev-parse", "HEAD"])?);
    assert!(chrono::DateTime::parse_from_rfc3339(rows[0]["createdAt"].as_str().unwrap()).is_ok());

    *policy.0.lock().unwrap() = (Some("workspace.get"), Some(id.into()));
    assert_eq!(
        request(&mut client, LIST, "row-denied", json!({"cwd":root})).await?["worktrees"],
        json!([])
    );
    *policy.0.lock().unwrap() = (None, None);
    fs::write(path.join("fixture"), "dirty worktree preserved\n")?;
    let archive = json!({"workspaceId":id,"worktreePath":cwd,"repoRoot":root,"scope":"workspace"});
    let mut deletes = archive.clone();
    deletes["deleteWorktreeFromDisk"] = json!(true);
    assert_eq!(
        request(&mut client, ARCHIVE, "delete-denied", deletes).await?["success"],
        false
    );
    *policy.0.lock().unwrap() = (Some("workspace.archive"), Some(id.into()));
    assert_eq!(
        request(&mut client, ARCHIVE, "archive", archive.clone()).await?["success"],
        false
    );
    *policy.0.lock().unwrap() = (None, None);
    let archived = request(&mut client, ARCHIVE, "archive", archive.clone()).await?;
    assert_eq!(archived["success"], true, "{archived}");
    assert_eq!(archived["removedDirectory"], false);
    assert_eq!(archived["directoryLeftBehind"]["path"], cwd);
    *policy.0.lock().unwrap() = (Some("workspace.archive"), Some(id.into()));
    assert_eq!(
        request(&mut client, ARCHIVE, "archive", archive.clone()).await?["success"],
        false
    );
    *policy.0.lock().unwrap() = (None, None);
    assert_eq!(
        request(&mut client, ARCHIVE, "archive", archive).await?,
        archived
    );
    assert_eq!(
        request(&mut client, LIST, "archived-list", json!({"cwd":root})).await?["worktrees"],
        json!([])
    );
    assert_eq!(
        fs::read_to_string(path.join("fixture"))?,
        "dirty worktree preserved\n"
    );
    assert_eq!(fs::read_to_string(root.join("fixture"))?, "original\n");
    daemon.stop(&mut client).await?;
    Ok(())
}

#[derive(Default)]
struct DenyFetch(Mutex<Option<Value>>);

impl AccessPolicy for DenyFetch {
    fn authorize(&self, _: Origin, _: Option<&str>, action: &str, input: &Value) -> Result<()> {
        if action == "git.fetch" {
            *self.0.lock().unwrap() = Some(input.clone());
            anyhow::bail!("{PRIVATE}");
        }
        Ok(())
    }
}

#[tokio::test]
async fn legacy_pr_fetch_requires_permission_for_the_resolved_trusted_origin() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let root = temp.path().join("repo");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q", "-b", "main"])?;
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "base",
            "--allow-empty",
        ],
    )?;
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/fixture/demo.git",
        ],
    )?;
    init_home(&home)?;
    fs::create_dir_all(home.join("data"))?;
    let (workspace, project) = {
        let mut db = pilsner_storage::Store::open(&home.join("data/pilsner.db"))?;
        let cwd = root.to_str().context("fixture directory")?.to_owned();
        let project = db.register(&cwd, "Fixture", true)?;
        let workspace = db.create_workspace(
            "fixture",
            pilsner_storage::Workspace {
                id: String::new(),
                project_id: project.id.clone(),
                name: "Fixture".into(),
                cwd,
                kind: "local_checkout".into(),
                archived: false,
                background: false,
            },
        )?;
        (workspace.id, project.id)
    };
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","trustedWorkspaces":[workspace],
            "forge":{"allowNetwork":true,"git":"/usr/bin/git"},
            "providers":{"codex":{"disabled":true},"claude":{"disabled":true},"copilot":{"disabled":true},
              "omp":{"disabled":true},"opencode":{"disabled":true},"pi":{"disabled":true}},
        }))?,
    )?;
    let policy = Arc::new(DenyFetch::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let response = request(
        &mut client,
        CREATE,
        "fetch-denied",
        json!({"cwd":root,"githubPrNumber":7}),
    )
    .await?;
    assert_eq!(response["errorCode"], "NOT_ALLOWED");
    assert!(response["workspace"].is_null());
    let scope = policy
        .0
        .lock()
        .unwrap()
        .clone()
        .context("missing git.fetch authorization check")?;
    assert_eq!(scope["workspaceId"], workspace);
    assert_eq!(scope["projectId"], project);
    assert_eq!(scope["cwd"], json!(root));
    assert_eq!(
        scope["source"]["checkoutSource"],
        json!({
            "kind":"change_request","number":7,"forge":"github","projectPath":"fixture/demo"
        })
    );
    assert!(fs::read_dir(home.join("worktrees"))?.next().is_none());
    daemon.stop(&mut client).await
}
