//! Manual refresh delivers forge data only to receivers with forge access.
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
    fs, os::unix::fs::PermissionsExt, path::Path, process::Command, sync::Arc, time::Duration,
};
use tokio::time::timeout;

const CHECKOUT: &str = "checkout_status_update";
const PR: &str = "checkout_pr_status_request";
const PRIVATE: &str = "fixture-private-policy-detail";

const TOOL: &str = r#"#!/usr/bin/python3
import json, pathlib, sys
tool = pathlib.Path(sys.argv[0])
root = tool.parent
args = sys.argv[1:]
sha = 'abcdef0123456789abcdef0123456789abcdef01'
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
    print(json.dumps(dict(number=15,title=title,state='OPEN',
        url='https://github.com/fixture/refresh/pull/15',baseRefName='main',
        headRefName='topic',headRefOid=sha,statusCheckRollup=[])))
else:
    raise AssertionError(args)
"#;

struct Policy;

impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, _: Option<&str>, method: &str, _: &Value) -> Result<()> {
        ensure!(origin != Origin::Password || method != PR, "{PRIVATE}");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_refresh_delivers_forge_status_only_to_authorized_receivers() -> Result<()> {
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
    let providers: serde_json::Map<_, _> = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect();
    fs::write(home.join("config.json"), json!({
        "listen":"127.0.0.1:0","passwordFile":password_file,"providers":providers,
        "forge":{"git":root.join("git-fixture"),"gh":root.join("gh-fixture"),"allowNetwork":true}
    }).to_string())?;

    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, Arc::new(Policy)),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token)).await?;
    let mut viewer = Client::connect(&url, Auth::Password(password.into())).await?;
    owner
        .request("workspace.create", json!({"cwd":checkout}))
        .await?;

    owner
        .send_session(json!({"type":PR,"cwd":checkout,"requestId":"old"}))
        .await?;
    let initial = receive(&mut owner, |msg| msg["payload"]["requestId"] == "old").await?;
    assert_eq!(initial["type"], "checkout_pr_status_response");
    assert_eq!(initial["payload"]["status"]["title"], "Old fixture PR");
    viewer
        .send_session(json!({"type":PR,"cwd":checkout,"requestId":"denied"}))
        .await?;
    let denied = receive(&mut viewer, |msg| msg["payload"]["requestId"] == "denied").await?;
    assert!(denied["payload"]["error"].is_string());
    assert!(denied["payload"]["status"].is_null());
    assert_eq!(
        fs::read_to_string(root.join("pr-reads"))?,
        "Old fixture PR\n"
    );

    let owner_sub = subscribe(&mut owner).await?;
    let viewer_sub = subscribe(&mut viewer).await?;
    fs::write(root.join("status"), "Fresh fixture PR")?;
    owner
        .send_session(
            json!({"type":"checkout.refresh.request","cwd":checkout,"requestId":"refresh"}),
        )
        .await?;
    let mut approved = None;
    let mut refreshed = None;
    while approved.is_none() || refreshed.is_none() {
        let reply = receive(&mut owner, |msg| {
            msg["type"] == CHECKOUT || msg["payload"]["requestId"] == "refresh"
        })
        .await?;
        if reply["type"] == CHECKOUT {
            approved = Some(reply["payload"].clone());
        } else {
            assert_eq!(reply["type"], "checkout.refresh.response");
            refreshed = Some(reply["payload"].clone());
        }
    }
    let local = receive(&mut viewer, |msg| msg["type"] == CHECKOUT).await?;
    let local = &local["payload"];
    let approved = approved.unwrap();
    assert_eq!(refreshed.unwrap()["success"], true);
    for row in [&approved, local] {
        assert_eq!(row["currentBranch"], "topic");
        assert_eq!(row["cwd"], json!(checkout));
        assert!(!row.to_string().contains(PRIVATE));
    }
    assert_eq!(approved["subscriptionId"], owner_sub);
    assert_eq!(local["subscriptionId"], viewer_sub);
    assert!(
        local.get("prStatus").is_none(),
        "restricted viewer received forge status"
    );
    assert_eq!(approved["prStatus"]["status"]["title"], "Fresh fixture PR");
    assert_eq!(approved["prStatus"]["status"]["number"], 15);
    assert_eq!(
        fs::read_to_string(root.join("pr-reads"))?,
        "Old fixture PR\nFresh fixture PR\n"
    );
    viewer.close().await?;
    daemon.stop(&mut owner).await
}
