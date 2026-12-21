//! Discard receipts do not bypass checkout and file authorization.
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

const DISCARD: &str = "checkout.discard_changes.request";
const WRITE: &str = "fs.file.write.request";
const DELETE: &str = "fs.entry.delete.request";
const TRACKED: &str = "tracked.txt";
const DRAFT: &str = "draft.txt";
const ORIGINAL: &str = "original fixture content\n";
const PRIVATE: &str = "private fixture policy explanation";

type Rule = (&'static str, Option<&'static str>);

#[derive(Default)]
struct Rules {
    cwd: Value,
    workspace_id: Value,
    deny: Option<Rule>,
    denied: Vec<(String, Value)>,
    checked: Vec<(String, Value)>,
}

#[derive(Default)]
struct Policy(Mutex<Rules>);

impl Policy {
    fn set_rule(&self, deny: Option<Rule>) {
        let mut rules = self.0.lock().unwrap();
        rules.deny = deny;
        rules.denied.clear();
        rules.checked.clear();
    }

    fn assert_denied(&self, (action, path): Rule) {
        let rules = self.0.lock().unwrap();
        assert!(
            rules.denied.contains(&(action.to_owned(), json!(path))),
            "{action} was not denied for {path:?}: {:?}",
            rules.checked,
        );
    }

    fn assert_batch_checked(&self) {
        let rules = self.0.lock().unwrap();
        for (action, path) in [
            (DISCARD, None),
            (WRITE, Some(TRACKED)),
            (DELETE, Some(DRAFT)),
        ] {
            assert!(
                rules.checked.contains(&(action.to_owned(), json!(path))),
                "No {action} check for {path:?}: {:?}",
                rules.checked,
            );
        }
    }
}

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, action: &str, input: &Value) -> Result<()> {
        if matches!(action, DISCARD | WRITE | DELETE) {
            let mut rules = self.0.lock().unwrap();
            ensure!(
                rules.workspace_id.is_string()
                    && input["workspaceId"] == rules.workspace_id
                    && input["cwd"] == rules.cwd,
                "{PRIVATE}: missing registered scope",
            );
            let path = input["path"].clone();
            if action == DISCARD {
                ensure!(path.is_null(), "{PRIVATE}: unexpected discard target");
            } else {
                ensure!(
                    matches!(path.as_str(), Some(TRACKED | DRAFT)),
                    "{PRIVATE}: expected a relative file path"
                );
            }
            rules.checked.push((action.into(), path.clone()));
            if rules
                .deny
                .is_some_and(|(method, denied)| method == action && json!(denied) == path)
            {
                rules.denied.push((action.into(), path));
                anyhow::bail!("{PRIVATE}");
            }
        }
        Ok(())
    }
}

fn git(cwd: &Path, args: &[&str]) -> Result<()> {
    let command = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    ensure!(command.status.success(), "fixture Git setup failed");
    Ok(())
}

async fn discard(client: &mut Client, cwd: &Path, id: &str) -> Result<Value> {
    // Scope must come from the registered checkout, not from a caller-provided ID.
    client
        .send_session(json!({"type":DISCARD, "cwd":cwd, "requestId":id, "paths":[TRACKED,DRAFT]}))
        .await?;
    timeout(Duration::from_secs(30), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            let payload = &message["payload"];
            if frame["type"] == "session" && payload["requestId"] == id {
                assert_eq!(
                    message["type"], "checkout.discard_changes.response",
                    "{message}"
                );
                assert_eq!(payload["cwd"], json!(cwd), "{payload}");
                return Ok(payload.clone());
            }
        }
    })
    .await
    .context("waiting for discard receipt")?
}

fn denied(payload: &Value) {
    assert_eq!(payload["success"], false, "{payload}");
    assert_eq!(payload["error"]["code"], "NOT_ALLOWED", "{payload}");
    assert!(!payload.to_string().contains(PRIVATE), "{payload}");
}

fn assert_files(cwd: &Path, tracked: &str, draft: &str) -> Result<()> {
    assert_eq!(fs::read_to_string(cwd.join(TRACKED))?, tracked);
    assert_eq!(fs::read_to_string(cwd.join(DRAFT))?, draft);
    Ok(())
}

#[tokio::test]
async fn discard_requires_current_checkout_and_file_permissions_even_for_replay() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let home = root.join("home");
    let cwd = root.join("fixture checkout");
    fs::create_dir(&cwd)?;
    git(&cwd, &["init", "-q", "-b", "main"])?;
    git(&cwd, &["config", "user.name", "Fixture"])?;
    git(&cwd, &["config", "user.email", "fixture@example.invalid"])?;
    fs::write(cwd.join(TRACKED), ORIGINAL)?;
    git(&cwd, &["add", "--", TRACKED])?;
    git(
        &cwd,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "Fixture",
        ],
    )?;
    init_home(&home)?;
    let providers: serde_json::Map<_, _> = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.into(), json!({"disabled":true,"probe":false})))
        .collect();
    let mut config = json!({"listen":"127.0.0.1:0","providers":providers});
    let config_path = home.join("config.json");
    fs::write(&config_path, config.to_string())?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let credential = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(&url, Auth::Local(credential)).await?;
    let workspace = client
        .request("workspace.create", json!({"cwd":cwd}))
        .await?;
    assert!(workspace["id"].is_string());
    {
        let mut rules = policy.0.lock().unwrap();
        rules.cwd = json!(cwd);
        rules.workspace_id = workspace["id"].clone();
    }
    config["trustedWorkspaces"] = json!([workspace["id"]]);
    fs::write(&config_path, config.to_string())?;
    assert_eq!(client.request("reload", json!({})).await?["reloaded"], true);

    fs::write(cwd.join(TRACKED), "tracked work\n")?;
    fs::write(cwd.join(DRAFT), "untracked work\n")?;
    let rules = [
        (DISCARD, None),
        (WRITE, Some(TRACKED)),
        (DELETE, Some(DRAFT)),
    ];
    for (index, rule) in rules.into_iter().enumerate() {
        policy.set_rule(Some(rule));
        denied(&discard(&mut client, &cwd, &format!("denied-{index}")).await?);
        policy.assert_denied(rule);
        assert_files(&cwd, "tracked work\n", "untracked work\n")?;
    }

    policy.set_rule(None);
    let receipt = discard(&mut client, &cwd, "completed-discard").await?;
    assert_eq!(receipt["success"], true, "{receipt}");
    assert!(receipt["error"].is_null(), "{receipt}");
    policy.assert_batch_checked();
    assert_eq!(fs::read_to_string(cwd.join(TRACKED))?, ORIGINAL);
    assert!(!cwd.join(DRAFT).try_exists()?);

    fs::write(cwd.join(TRACKED), "new tracked work\n")?;
    fs::write(cwd.join(DRAFT), "new untracked work\n")?;
    for rule in rules {
        policy.set_rule(Some(rule));
        denied(&discard(&mut client, &cwd, "completed-discard").await?);
        policy.assert_denied(rule);
        assert_files(&cwd, "new tracked work\n", "new untracked work\n")?;
    }

    policy.set_rule(None);
    assert_eq!(
        discard(&mut client, &cwd, "completed-discard").await?,
        receipt
    );
    policy.assert_batch_checked();
    assert_files(&cwd, "new tracked work\n", "new untracked work\n")?;
    daemon.stop(&mut client).await
}
