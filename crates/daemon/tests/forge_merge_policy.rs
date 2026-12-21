//! Forge mutations require current authority over the registered checkout and resolved PR.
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
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const MERGE: &str = "checkout_pr_merge_request";
const FORGE_AUTO: &str = "checkout.forge.set_auto_merge.request";
const GITHUB_AUTO: &str = "checkout.github.set_auto_merge.request";
const INSPECT: &str = "forge.inspect";
const EDIT: &str = "forge.edit";
const SHA: &str = "abcdef0123456789abcdef0123456789abcdef01";
const PRIVATE: &str = "fixture-private-forge-policy-detail";
const NODE_ID: &str = "PR_fixture_private_identity";

const TOOL: &str = r#"#!/usr/bin/python3
import json, pathlib, sys, time

tool = pathlib.Path(sys.argv[0])
root = tool.parent
args = sys.argv[1:]
sha = "abcdef0123456789abcdef0123456789abcdef01"
with (root / "calls").open("a") as log:
    print(tool.name, *args, file=log)

if tool.name == "git-fixture":
    print({
        ("config", "--local", "--get-all", "remote.origin.url"): "https://github.com/fixture/demo.git",
        ("branch", "--show-current"): "topic",
        ("rev-parse", "--verify", "HEAD"): sha,
    }[tuple(args)])
else:
    assert args[:4] == ["api", "--hostname", "github.com", "--method"], args
    pr = dict(number=15, node_id="PR_fixture_private_identity", state="open",
              base=dict(ref="main", repo=dict(full_name="fixture/demo", id=42)),
              head=dict(ref="topic", sha=sha))
    path = "repos/fixture/demo/pulls"
    if args[4] == "GET" and args[5].startswith(path + "?"):
        print(json.dumps([pr]))
    elif args[4:] == ["GET", path + "/15"]:
        armed = root / "delay-final-read"
        if armed.exists():
            first = root / "first-read"
            if first.exists():
                (root / "entered-final-read").touch()
                deadline = time.monotonic() + 15
                while not (root / "release-final-read").exists():
                    assert time.monotonic() < deadline, "fixture read was never released"
                    time.sleep(0.01)
            else:
                first.touch()
        print(json.dumps(pr))
    elif args[4:] == ["PUT", "--input", "-", path + "/15/merge"]:
        assert json.load(sys.stdin) == {"sha": sha, "merge_method": "squash"}
        print(json.dumps(dict(merged=True, sha="1" * 40)))
    else:
        raise AssertionError(args)
"#;

fn target() -> Value {
    json!({
        "forge": "github", "host": "github.com", "repository": "fixture/demo", "repositoryId": 42,
        "number": 15, "nodeId": NODE_ID, "baseRef": "main", "headRef": "topic", "headSha": SHA,
        "operation": "merge", "mergeMethod": "squash"
    })
}

#[derive(Default)]
struct Rules {
    cwd: Value,
    workspace_id: Value,
    deny: Option<(&'static str, bool)>,
    refused: Vec<(String, Value)>,
    checked: Vec<(String, Value)>,
}

#[derive(Default)]
struct Policy(Mutex<Rules>);

impl Policy {
    fn deny(&self, rule: Option<(&'static str, bool)>) {
        let mut rules = self.0.lock().unwrap();
        rules.deny = rule;
        rules.refused.clear();
        rules.checked.clear();
    }

    fn assert_refused(&self, method: &str, expected_target: &Value) {
        let rules = self.0.lock().unwrap();
        assert_eq!(
            rules.refused,
            [(method.to_owned(), expected_target.clone())]
        );
    }

    fn checked_target(&self, method: &str) -> usize {
        let target = target();
        self.0
            .lock()
            .unwrap()
            .checked
            .iter()
            .filter(|(name, value)| name == method && *value == target)
            .count()
    }
}

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if matches!(method, MERGE | FORGE_AUTO | GITHUB_AUTO | INSPECT | EDIT) {
            let mut rules = self.0.lock().unwrap();
            ensure!(
                rules.workspace_id.is_string()
                    && input["workspaceId"] == rules.workspace_id
                    && input["cwd"] == rules.cwd,
                "{PRIVATE}: unresolved workspace"
            );
            let resolved = input["target"].clone();
            ensure!(
                resolved.is_null() || resolved == target(),
                "{PRIVATE}: wrong target"
            );
            rules.checked.push((method.to_owned(), resolved.clone()));
            if rules.deny.is_some_and(|(name, needs_target)| {
                name == method && (!needs_target || !resolved.is_null())
            }) {
                rules.refused.push((method.to_owned(), resolved));
                anyhow::bail!("{PRIVATE}");
            }
        }
        Ok(())
    }
}

fn seed_checkout(path: &Path) -> Result<()> {
    fs::create_dir(path)?;
    for args in [
        &["init", "-q", "-b", "topic"][..],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "Fixture",
        ],
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/fixture/demo.git",
        ],
    ] {
        let output = Command::new("git")
            .args(args)
            .current_dir(path)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()?;
        ensure!(output.status.success(), "fixture Git initialization failed");
    }
    Ok(())
}

fn request(method: &str, cwd: &Path, id: &str) -> Value {
    let mut frame = json!({"type":method, "cwd":cwd, "requestId":id, "mergeMethod":"squash"});
    if method != MERGE {
        frame["enabled"] = json!(true);
    }
    frame
}

async fn receive(client: &mut Client, request: &Value) -> Result<Value> {
    let kind = request["type"].as_str().context("fixture method missing")?;
    let response = format!("{}response", kind.strip_suffix("request").unwrap());
    timeout(Duration::from_secs(30), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            let payload = &message["payload"];
            if frame["type"] == "session" && payload["requestId"] == request["requestId"] {
                assert_eq!(message["type"], response, "{message}");
                assert_eq!(payload["cwd"], request["cwd"], "{message}");
                return Ok(payload.clone());
            }
        }
    })
    .await
    .context("waiting for forge mutation response")?
}

async fn exchange(client: &mut Client, request: &Value) -> Result<Value> {
    client.send_session(request.clone()).await?;
    receive(client, request).await
}

fn denied(reply: &Value) {
    assert_eq!(reply["success"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "NOT_ALLOWED", "{reply}");
    let serialized = reply.to_string();
    for private in [PRIVATE, NODE_ID, SHA] {
        assert!(
            !serialized.contains(private),
            "private forge data in refusal"
        );
    }
}

fn calls(root: &Path) -> Result<String> {
    match fs::read_to_string(root.join("calls")) {
        Ok(calls) => Ok(calls),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

fn mutation_count(calls: &str) -> usize {
    calls
        .lines()
        .filter(|line| line.contains(" --method PUT "))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forge_merge_checks_current_authority_at_preparation_dispatch_and_replay() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let home = root.join("home");
    let checkout = root.join("fixture checkout");
    seed_checkout(&checkout)?;
    init_home(&home)?;
    for name in ["git-fixture", "gh-fixture"] {
        let path = root.join(name);
        fs::write(&path, TOOL)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    let providers: serde_json::Map<_, _> = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect();
    let mut config = json!({
        "listen":"127.0.0.1:0", "providers":providers,
        "forge":{"git":root.join("git-fixture"),"gh":root.join("gh-fixture"),
            "allowNetwork":true,"allowWrites":true,"timeoutMs":20000}
    });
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
        .request("workspace.create", json!({"cwd":checkout}))
        .await?;
    assert!(workspace["id"].is_string());
    {
        let mut rules = policy.0.lock().unwrap();
        rules.cwd = json!(checkout);
        rules.workspace_id = workspace["id"].clone();
    }
    config["trustedWorkspaces"] = json!([workspace["id"]]);
    fs::write(&config_path, config.to_string())?;
    assert_eq!(client.request("reload", json!({})).await?["reloaded"], true);

    for (route, gate) in [
        (MERGE, MERGE),
        (FORGE_AUTO, FORGE_AUTO),
        (GITHUB_AUTO, GITHUB_AUTO),
        (MERGE, INSPECT),
        (MERGE, EDIT),
    ] {
        policy.deny(Some((gate, false)));
        denied(&exchange(&mut client, &request(route, &checkout, gate)).await?);
        policy.assert_refused(gate, &Value::Null);
        assert!(calls(&root)?.is_empty(), "{gate} denial started a tool");
    }

    policy.deny(Some((EDIT, true)));
    denied(&exchange(&mut client, &request(MERGE, &checkout, "resolved-denial")).await?);
    policy.assert_refused(EDIT, &target());
    let prepared = calls(&root)?;
    assert!(prepared.contains(" --method GET "));
    assert_eq!(mutation_count(&prepared), 0, "{prepared}");

    policy.deny(None);
    let pending = request(MERGE, &checkout, "revoked-before-dispatch");
    fs::write(root.join("delay-final-read"), "")?;
    client.send_session(pending.clone()).await?;
    timeout(Duration::from_secs(12), async {
        while !root.join("entered-final-read").try_exists()? {
            sleep(Duration::from_millis(15)).await;
        }
        Ok::<(), std::io::Error>(())
    })
    .await
    .context("waiting for the final target recheck")??;
    assert!(
        policy.checked_target(EDIT) > 0,
        "target was not checked after preparation"
    );
    policy.deny(Some((EDIT, true)));
    fs::write(root.join("release-final-read"), "")?;
    denied(&receive(&mut client, &pending).await?);
    policy.assert_refused(EDIT, &target());
    fs::remove_file(root.join("delay-final-read"))?;
    assert_eq!(
        mutation_count(&calls(&root)?),
        0,
        "revoked request reached the write"
    );

    policy.deny(None);
    let completed = request(MERGE, &checkout, "completed");
    let success = exchange(&mut client, &completed).await?;
    assert_eq!(success["success"], true, "{success}");
    assert!(success["error"].is_null(), "{success}");
    assert!(
        policy.checked_target(EDIT) >= 2,
        "target was not checked before dispatch"
    );
    let after_success = calls(&root)?;
    assert_eq!(mutation_count(&after_success), 1, "{after_success}");
    for rule in [(EDIT, false), (EDIT, true)] {
        policy.deny(Some(rule));
        denied(&exchange(&mut client, &completed).await?);
        policy.assert_refused(EDIT, &if rule.1 { target() } else { Value::Null });
        assert_eq!(
            calls(&root)?,
            after_success,
            "denied replay started a forge helper"
        );
    }
    policy.deny(None);
    assert_eq!(exchange(&mut client, &completed).await?, success);
    assert_eq!(
        calls(&root)?,
        after_success,
        "authorized replay repeated a forge helper"
    );
    daemon.stop(&mut client).await
}
