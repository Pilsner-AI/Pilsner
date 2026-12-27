//! A setup opt-in must authorize both worktrees before copying or running anything.
#![cfg(unix)]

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
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const PRIVATE_POLICY_DETAIL: &str = "fixture-only policy reason";

#[derive(Default)]
struct Policy {
    forbidden: Mutex<Option<&'static str>>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl Policy {
    fn take_calls(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, _: Option<&str>, method: &str, args: &Value) -> Result<()> {
        ensure!(origin == Origin::Local, "expected the local fixture owner");
        if matches!(method, "worktree.copy_include" | "script.run") {
            self.calls
                .lock()
                .unwrap()
                .push((method.into(), args.clone()));
        }
        ensure!(
            Some(method) != *self.forbidden.lock().unwrap(),
            "{PRIVATE_POLICY_DETAIL}"
        );
        Ok(())
    }
}

fn git(repo: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

async fn wire(
    client: &mut Client,
    kind: &str,
    response: &str,
    id: &str,
    mut body: Value,
) -> Result<Value> {
    body["type"] = json!(kind);
    body["requestId"] = json!(id);
    client.send_session(body).await?;
    timeout(Duration::from_secs(30), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            if frame["type"] == "session" && message["payload"]["requestId"] == id {
                assert_eq!(message["type"], response, "{message}");
                return Ok(message["payload"].clone());
            }
        }
    })
    .await?
}

async fn setup(client: &mut Client, id: &str, workspace: &str) -> Result<Value> {
    wire(
        client,
        "workspace.setup.run.request",
        "workspace.setup.run.response",
        id,
        json!({"workspaceId":workspace}),
    )
    .await
}

async fn setup_state(client: &mut Client, workspace: &str) -> Result<Value> {
    let result = wire(
        client,
        "workspace_setup_status_request",
        "workspace_setup_status_response",
        "observe-setup",
        json!({"workspaceId":workspace}),
    )
    .await?;
    Ok(result["snapshot"]["status"].clone())
}

fn assert_untouched(tree: &Path) {
    for name in ["included.local", "runs", "finished"] {
        assert!(
            !tree.join(name).exists(),
            "{name} appeared before authorization"
        );
    }
}

fn assert_denied(reply: &Value, workspace: &str) {
    assert_eq!(reply["workspaceId"], workspace);
    assert_eq!(reply["started"], false);
    assert!(
        reply["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    assert!(!reply.to_string().contains(PRIVATE_POLICY_DETAIL));
}

#[tokio::test]
async fn blocked_workspace_setup_checks_resolved_source_and_destination_before_effects()
-> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    let repo = fixture.path().join("project");
    fs::create_dir(&repo)?;
    let repo = repo.canonicalize()?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    fs::write(repo.join(".gitignore"), "included.local\n")?;
    fs::write(repo.join(".worktreeinclude"), "included.local\n")?;
    fs::write(repo.join("included.local"), "fixture include contents\n")?;
    let command = "test -f included.local || exit 1; echo run >> runs; echo fixture-output; for tick in $(seq 1 150); do if test -f release; then echo fixture-stderr >&2; touch finished; exit; fi; sleep 0.1; done; exit 1";
    fs::write(
        repo.join("pilsner.json"),
        serde_json::to_vec(&json!({"worktree":{"setup":command}}))?,
    )?;
    git(
        &repo,
        &["add", ".gitignore", ".worktreeinclude", "pilsner.json"],
    )?;
    git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
    )?;

    init_home(&home)?;
    let config = home.join("config.json");
    fs::write(&config, r#"{"listen":"127.0.0.1:0"}"#)?;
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
    assert_eq!(client.info["features"]["workspaceSetupRun"], true);
    let source = client
        .request(
            "mcp.workspace.create",
            json!({"args":{"path":repo,"isolation":"local"}}),
        )
        .await?;
    let source_id = source["workspaceId"]
        .as_str()
        .context("missing source workspace")?;
    let project = source["projectId"].as_str().context("missing project")?;
    let target = client.request(
        "mcp.workspace.create", json!({"args":{
            "path":repo,"isolation":"worktree","baseBranch":"main","branchName":"setup-policy-fixture"
        }}),
    ).await?;
    let id = target["workspaceId"]
        .as_str()
        .context("missing worktree ID")?;
    let tree = PathBuf::from(target["cwd"].as_str().context("missing worktree path")?);
    assert_ne!(id, source_id);
    assert_ne!(tree, repo);
    assert!(tree.starts_with(home.join("worktrees")));
    assert_eq!(target["projectId"], project);
    assert_eq!(setup_state(&mut client, id).await?, "blocked");
    assert!(policy.take_calls().is_empty());
    assert_untouched(&tree);

    assert_denied(&setup(&mut client, "untrusted", id).await?, id);
    assert_eq!(setup_state(&mut client, id).await?, "blocked");
    assert!(policy.take_calls().is_empty());
    assert_untouched(&tree);
    fs::write(
        &config,
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","trustedWorkspaces":[source_id, id]
        }))?,
    )?;
    assert_eq!(client.request("reload", json!({})).await?["reloaded"], true);

    let copy = (
        "worktree.copy_include".to_owned(),
        json!({
            "workspaceId":source_id,"projectId":project,"cwd":repo,"targetWorkspaceId":id
        }),
    );
    let run = (
        "script.run".to_owned(),
        json!({
            "workspaceId":id,"projectId":project,"cwd":tree
        }),
    );
    *policy.forbidden.lock().unwrap() = Some("worktree.copy_include");
    assert_denied(&setup(&mut client, "copy-denied", id).await?, id);
    assert_eq!(policy.take_calls(), std::slice::from_ref(&copy));
    assert_eq!(setup_state(&mut client, id).await?, "blocked");
    assert_untouched(&tree);

    *policy.forbidden.lock().unwrap() = Some("script.run");
    assert_denied(&setup(&mut client, "script-denied", id).await?, id);
    assert_eq!(policy.take_calls(), [copy.clone(), run.clone()]);
    assert_eq!(setup_state(&mut client, id).await?, "blocked");
    assert_untouched(&tree);

    *policy.forbidden.lock().unwrap() = None;
    assert_eq!(
        setup(&mut client, "authorized", id).await?,
        json!({
            "requestId":"authorized","workspaceId":id,"started":true,"error":null
        })
    );
    assert_eq!(policy.take_calls(), [copy.clone(), run.clone(), copy, run]);
    let runs = tree.join("runs");
    timeout(Duration::from_secs(10), async {
        while !runs.is_file() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(
        fs::read_to_string(tree.join("included.local"))?,
        "fixture include contents\n"
    );
    assert_eq!(setup_state(&mut client, id).await?, "running");
    assert_eq!(
        setup(&mut client, "retry-running", id).await?,
        json!({
            "requestId":"retry-running","workspaceId":id,"started":false,"error":null
        })
    );
    assert!(policy.take_calls().is_empty());
    fs::write(tree.join("release"), "")?;
    timeout(Duration::from_secs(10), async {
        loop {
            match setup_state(&mut client, id).await?.as_str() {
                Some("completed") => return Ok(()),
                Some("running") => sleep(Duration::from_millis(20)).await,
                other => anyhow::bail!("unexpected setup state: {other:?}"),
            }
        }
    })
    .await??;
    let output = wire(
        &mut client,
        "workspace_setup_status_request",
        "workspace_setup_status_response",
        "finished-output",
        json!({"workspaceId":id}),
    )
    .await?;
    let command = &output["snapshot"]["detail"]["commands"][0];
    assert_eq!(command["status"], "completed");
    assert_eq!(command["exitCode"], 0);
    let log = command["log"].as_str().context("missing setup output")?;
    assert!(log.contains("fixture-output") && log.contains("fixture-stderr"));
    assert_eq!(
        setup(&mut client, "retry-completed", id).await?,
        json!({
            "requestId":"retry-completed","workspaceId":id,"started":false,"error":null
        })
    );
    assert!(policy.take_calls().is_empty());
    assert!(tree.join("finished").is_file());
    assert_eq!(fs::read_to_string(runs)?, "run\n");
    assert!(!repo.join("runs").exists());
    daemon.stop(&mut client).await
}
