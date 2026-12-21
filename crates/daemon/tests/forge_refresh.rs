//! Direct reads and refreshes deliver forge data only under current checkout access.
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
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const CHECKOUT: &str = "checkout_status_update";
const PR: &str = "checkout_pr_status_request";
const INSPECT: &str = "forge.inspect";
const REFRESH: &str = "checkout.refresh.request";
const PRIVATE: &str = "fixture-private-policy-detail";

const TOOL: &str = r#"#!/usr/bin/python3
import json, pathlib, sys, time
tool = pathlib.Path(sys.argv[0])
root = tool.parent
args = sys.argv[1:]
sha = 'abcdef0123456789abcdef0123456789abcdef01'
with (root / 'calls').open('a') as log:
    print(tool.name, *args, file=log)
if tool.name == 'git-fixture':
    print({('config','--local','--get','remote.origin.url'):'git@github.com:fixture/refresh.git',
           ('branch','--show-current'):'topic', ('rev-parse','--verify','HEAD'):sha}[tuple(args)])
elif args == ['auth','status','--hostname','github.com']:
    pass
elif args[:4] == ['api','--hostname','github.com','--method'] and args[-1].startswith('repos/fixture/refresh/pulls?'):
    print(json.dumps([dict(number=15,title='Fixture PR',state='open',
        html_url='https://github.com/fixture/refresh/pull/15',
        base=dict(ref='main'),head=dict(ref='topic',sha=sha))]))
elif args[:6] == ['pr','view','15','--repo','github.com/fixture/refresh','--json']:
    title = (root / 'status').read_text()
    with (root / 'pr-reads').open('a') as log:
        print(title, file=log)
    if (root / 'delay').exists():
        (root / 'entered').write_text(title)
        while not (root / 'release').exists():
            time.sleep(0.01)
        (root / 'finished').write_text(title)
    print(json.dumps(dict(number=15,title=title,state='OPEN',
        url='https://github.com/fixture/refresh/pull/15',baseRefName='main',
        headRefName='topic',headRefOid=sha,statusCheckRollup=[])))
else:
    raise AssertionError(args)
"#;

#[derive(Default)]
struct Policy(Mutex<Rules>);

#[derive(Default)]
struct Rules {
    checkout: Value,
    workspace_id: Value,
    denied: Option<&'static str>,
    denied_checks: usize,
}

impl Policy {
    fn deny_viewer(&self, method: Option<&'static str>) {
        let mut rules = self.0.lock().unwrap();
        rules.denied = method;
        rules.denied_checks = 0;
    }

    fn assert_denied(&self, method: &str) {
        let rules = self.0.lock().unwrap();
        assert_eq!(rules.denied, Some(method));
        assert!(
            rules.denied_checks > 0,
            "{method} never checked the resolved checkout"
        );
    }
}

impl AccessPolicy for Policy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        if matches!(method, PR | INSPECT) {
            let mut rules = self.0.lock().unwrap();
            ensure!(
                rules.workspace_id.is_string()
                    && input["workspaceId"] == rules.workspace_id
                    && input["cwd"] == rules.checkout,
                "{PRIVATE}: unresolved checkout for {method}"
            );
            if origin == Origin::Password && rules.denied == Some(method) {
                rules.denied_checks += 1;
                anyhow::bail!("{PRIVATE}");
            }
        }
        Ok(())
    }
}

fn git(root: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    ensure!(output.status.success(), "fixture Git setup failed");
    Ok(())
}

async fn receive(client: &mut Client, matches: impl Fn(&Value) -> bool) -> Result<Value> {
    timeout(Duration::from_secs(30), async {
        loop {
            let frame = client.recv().await?;
            if frame["type"] == "session" && matches(&frame["message"]) {
                let message = &frame["message"];
                return Ok(message.clone());
            }
        }
    })
    .await
    .context("waiting for correlated fixture frame")?
}

async fn subscribe(client: &mut Client) -> Result<String> {
    client
        .send_session(json!({"type":"session.events.set_subscription.request",
        "requestId":"watch","events":[CHECKOUT]}))
        .await?;
    let reply = receive(client, |msg| msg["payload"]["requestId"] == "watch").await?;
    assert_eq!(reply["type"], "session.events.set_subscription.response");
    Ok(reply["payload"]["subscriptionId"]
        .as_str()
        .context("missing subscription")?
        .to_owned())
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    checkout: PathBuf,
    config: Value,
    daemon: DaemonFixture,
    owner: Client,
    viewer: Client,
    policy: Arc<Policy>,
}

impl Fixture {
    async fn start() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let home = root.join("home");
        let checkout = root.join("checkout");
        fs::create_dir(&checkout)?;
        git(&checkout, &["init", "-q", "-b", "topic"])?;
        fs::write(checkout.join("note"), "fixture\n")?;
        git(&checkout, &["add", "--", "note"])?;
        git(
            &checkout,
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
        let password = "forgerefresh-fixture-password";
        let password_file = home.join("fixture-password");
        fs::write(&password_file, password)?;
        fs::set_permissions(&password_file, fs::Permissions::from_mode(0o600))?;
        for name in ["git-fixture", "gh-fixture"] {
            let path = root.join(name);
            fs::write(&path, TOOL)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        }
        fs::write(root.join("status"), "Old fixture PR")?;
        let providers: serde_json::Map<_, _> =
            ["claude", "codex", "copilot", "omp", "opencode", "pi"]
                .into_iter()
                .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
                .collect();
        let config = json!({
            "listen":"127.0.0.1:0","passwordFile":password_file,"providers":providers,
            "forge":{"git":root.join("git-fixture"),"gh":root.join("gh-fixture"),"allowNetwork":true,"timeoutMs":30000}
        });
        fs::write(home.join("config.json"), config.to_string())?;
        let policy = Arc::new(Policy::default());

        let daemon = DaemonFixture::start(
            &home,
            serve_with_policy(home.clone(), None, None, policy.clone()),
        )
        .await?;
        let url = format!("ws://{}/ws", daemon.endpoint.listen);
        let token = fs::read_to_string(home.join("runtime/local-credential"))?;
        let mut owner = Client::connect(&url, Auth::Local(token)).await?;
        let viewer = Client::connect(&url, Auth::Password(password.into())).await?;
        let workspace = owner
            .request("workspace.create", json!({"cwd":checkout}))
            .await?;
        assert!(workspace["id"].is_string());
        {
            let mut rules = policy.0.lock().unwrap();
            rules.checkout = json!(checkout);
            rules.workspace_id = workspace["id"].clone();
        }
        Ok(Self {
            _temp: temp,
            root,
            checkout,
            config,
            daemon,
            owner,
            viewer,
            policy,
        })
    }

    fn calls(&self) -> Result<String> {
        match fs::read_to_string(self.root.join("calls")) {
            Ok(calls) => Ok(calls),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error.into()),
        }
    }

    fn delay(&self, title: &str) -> Result<ReadGate> {
        for marker in ["entered", "finished", "release"] {
            match fs::remove_file(self.root.join(marker)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        fs::write(self.root.join("status"), title)?;
        fs::write(self.root.join("delay"), "")?;
        Ok(ReadGate(self.root.clone()))
    }

    async fn stop(mut self) -> Result<()> {
        self.viewer.close().await?;
        self.daemon.stop(&mut self.owner).await
    }
}

struct ReadGate(PathBuf);

impl ReadGate {
    async fn wait(&self, marker: &str, title: &str) -> Result<()> {
        timeout(Duration::from_secs(10), async {
            loop {
                match fs::read_to_string(self.0.join(marker)) {
                    Ok(value) if value == title => return Ok(()),
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
                sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .with_context(|| format!("waiting for forge fixture marker {marker}"))?
    }

    fn release(&self) -> Result<()> {
        fs::write(self.0.join("release"), "")?;
        Ok(())
    }
}

impl Drop for ReadGate {
    fn drop(&mut self) {
        let _ = self.release();
        let _ = fs::remove_file(self.0.join("delay"));
    }
}

async fn reply(client: &mut Client, request_id: &str) -> Result<Value> {
    receive(client, |msg| msg["payload"]["requestId"] == request_id).await
}

fn assert_denial(reply: &Value) {
    assert_eq!(reply["type"], "error", "{reply}");
    assert!(reply["payload"]["error"].is_string(), "{reply}");
    assert!(reply["payload"].get("status").is_none(), "{reply}");
    assert!(!reply.to_string().contains(PRIVATE), "{reply}");
}

async fn refresh(client: &mut Client, checkout: &Path, request_id: &str) -> Result<Value> {
    let mut update = None;
    let mut refreshed = false;
    while update.is_none() || !refreshed {
        let message = receive(client, |msg| {
            msg["type"] == CHECKOUT || msg["payload"]["requestId"] == request_id
        })
        .await?;
        if message["type"] == CHECKOUT {
            assert_eq!(message["payload"]["cwd"], json!(checkout));
            update = Some(message["payload"].clone());
        } else {
            assert_eq!(message["type"], "checkout.refresh.response", "{message}");
            assert_eq!(message["payload"]["success"], true, "{message}");
            refreshed = true;
        }
    }
    Ok(update.unwrap())
}

fn assert_local_update(update: &Value, checkout: &Path, subscription: &str) {
    assert_eq!(update["currentBranch"], "topic");
    assert_eq!(update["cwd"], json!(checkout));
    assert_eq!(update["subscriptionId"], subscription);
    assert!(update.get("prStatus").is_none(), "{update}");
    assert!(!update.to_string().contains(PRIVATE), "{update}");
}

async fn pr(client: &mut Client, checkout: &Path, request_id: &str) -> Result<()> {
    // The client omits workspaceId; the policy only accepts the registered scope.
    client
        .send_session(json!({"type":PR,"cwd":checkout,"requestId":request_id}))
        .await
}

async fn request_refresh(client: &mut Client, checkout: &Path, request_id: &str) -> Result<()> {
    client
        .send_session(json!({"type":REFRESH,"cwd":checkout,"requestId":request_id}))
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_refresh_delivers_forge_status_only_to_authorized_receivers() -> Result<()> {
    let mut fixture = Fixture::start().await?;
    let checkout = &fixture.checkout;
    let owner_sub = subscribe(&mut fixture.owner).await?;
    let viewer_sub = subscribe(&mut fixture.viewer).await?;

    pr(&mut fixture.owner, checkout, "old").await?;
    let initial = reply(&mut fixture.owner, "old").await?;
    assert_eq!(initial["type"], "checkout_pr_status_response");
    assert_eq!(initial["payload"]["status"]["title"], "Old fixture PR");

    fixture.policy.deny_viewer(Some(PR));
    fs::write(fixture.root.join("status"), "Fresh fixture PR")?;
    request_refresh(&mut fixture.owner, checkout, "refresh").await?;
    let approved = refresh(&mut fixture.owner, checkout, "refresh").await?;
    let local = receive(&mut fixture.viewer, |msg| msg["type"] == CHECKOUT).await?;
    assert_local_update(&local["payload"], checkout, &viewer_sub);
    assert_eq!(approved["currentBranch"], "topic");
    assert_eq!(approved["cwd"], json!(checkout));
    assert_eq!(approved["subscriptionId"], owner_sub);
    assert!(!approved.to_string().contains(PRIVATE));
    assert_eq!(approved["prStatus"]["status"]["title"], "Fresh fixture PR");
    assert_eq!(approved["prStatus"]["status"]["number"], 15);
    fixture.policy.assert_denied(PR);
    assert_eq!(
        fs::read_to_string(fixture.root.join("pr-reads"))?,
        "Old fixture PR\nFresh fixture PR\n"
    );

    for gate in [PR, INSPECT] {
        let calls = fixture.calls()?;
        fixture.policy.deny_viewer(Some(gate));
        request_refresh(&mut fixture.viewer, checkout, "denied-refresh").await?;
        let local = refresh(&mut fixture.viewer, checkout, "denied-refresh").await?;
        assert_local_update(&local, checkout, &viewer_sub);
        let other = receive(&mut fixture.owner, |msg| msg["type"] == CHECKOUT).await?;
        assert_local_update(&other["payload"], checkout, &owner_sub);
        fixture.policy.assert_denied(gate);
        assert_eq!(fixture.calls()?, calls, "denied refresh ran a forge helper");
    }

    fixture.policy.deny_viewer(None);
    let pending = fixture.delay("Revoked refresh result")?;
    request_refresh(&mut fixture.viewer, checkout, "revoked-refresh").await?;
    pending.wait("entered", "Revoked refresh result").await?;
    fixture.policy.deny_viewer(Some(INSPECT));
    pending.release()?;
    pending.wait("finished", "Revoked refresh result").await?;
    let revoked = refresh(&mut fixture.viewer, checkout, "revoked-refresh").await?;
    assert_local_update(&revoked, checkout, &viewer_sub);
    let other = receive(&mut fixture.owner, |msg| msg["type"] == CHECKOUT).await?;
    assert_local_update(&other["payload"], checkout, &owner_sub);
    fixture.policy.assert_denied(INSPECT);
    drop(pending);
    fixture.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_forge_reads_check_both_permissions_before_launch_and_delivery() -> Result<()> {
    let mut fixture = Fixture::start().await?;
    let checkout = &fixture.checkout;
    for gate in [PR, INSPECT] {
        let calls = fixture.calls()?;
        fixture.policy.deny_viewer(Some(gate));
        pr(&mut fixture.viewer, checkout, "denied").await?;
        assert_denial(&reply(&mut fixture.viewer, "denied").await?);
        fixture.policy.assert_denied(gate);
        assert_eq!(fixture.calls()?, calls, "denied read ran a forge helper");

        fixture.policy.deny_viewer(None);
        let title = format!("Revoked direct result for {gate}");
        let pending = fixture.delay(&title)?;
        pr(&mut fixture.viewer, checkout, "pending").await?;
        pending.wait("entered", &title).await?;
        fixture
            .viewer
            .send_session(json!({"type":"ping","requestId":"ready"}))
            .await?;
        let first = timeout(
            Duration::from_secs(5),
            receive(&mut fixture.viewer, |msg| {
                matches!(
                    msg["payload"]["requestId"].as_str(),
                    Some("pending" | "ready")
                )
            }),
        )
        .await
        .context("ping was blocked behind the forge read")??;
        assert_eq!(first["type"], "pong", "{first}");
        assert_eq!(first["payload"]["requestId"], "ready");
        assert!(!pending.0.join("release").exists());

        fixture.policy.deny_viewer(Some(gate));
        pending.release()?;
        pending.wait("finished", &title).await?;
        let revoked = reply(&mut fixture.viewer, "pending").await?;
        assert_denial(&revoked);
        assert!(!revoked.to_string().contains(&title), "{revoked}");
        fixture.policy.assert_denied(gate);
    }
    fixture.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reloading_forge_config_discards_an_in_flight_direct_read() -> Result<()> {
    let mut fixture = Fixture::start().await?;
    let checkout = &fixture.checkout;
    let title = "Result from previous forge configuration";
    let pending = fixture.delay(title)?;
    pr(&mut fixture.owner, checkout, "pending-reload").await?;
    pending.wait("entered", title).await?;

    fixture.config["forge"]["allowNetwork"] = json!(false);
    fs::write(
        fixture.root.join("home/config.json"),
        fixture.config.to_string(),
    )?;
    fixture
        .viewer
        .send_session(json!({"type":"daemon.config.reload.request","requestId":"reload"}))
        .await?;
    let report = reply(&mut fixture.viewer, "reload").await?;
    assert_eq!(report["type"], "daemon.config.reload.response", "{report}");
    assert_eq!(report["payload"]["appliedPaths"], json!(["forge"]));

    pending.release()?;
    pending.wait("finished", title).await?;
    let obsolete = reply(&mut fixture.owner, "pending-reload").await?;
    assert_denial(&obsolete);
    assert!(!obsolete.to_string().contains(title), "{obsolete}");
    drop(pending);
    fixture.stop().await
}
