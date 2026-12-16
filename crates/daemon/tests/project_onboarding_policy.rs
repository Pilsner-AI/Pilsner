//! Onboarding checks canonical resources before creating directories or registering projects.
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
    os::unix::fs::symlink,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;

const ADD: &str = "project.add.request";
const OPEN: &str = "open_project_request";
const CREATE: &str = "project.create_directory.request";
const PRIVATE: &str = "private fixture policy detail";

#[derive(Default)]
struct Policy {
    deny: Mutex<Option<&'static str>>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl Policy {
    fn deny(&self, method: Option<&'static str>) {
        *self.deny.lock().unwrap() = method;
    }

    fn take_calls(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
}

impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, _: Option<&str>, action: &str, args: &Value) -> Result<()> {
        ensure!(origin == Origin::Local, "fixture requires the local owner");
        if matches!(
            action,
            ADD | OPEN
                | CREATE
                | "project.create"
                | "workspace.create"
                | "file.write"
                | "project.clone"
                | "project.github.clone.request"
        ) {
            self.calls
                .lock()
                .unwrap()
                .push((action.into(), args.clone()));
        }
        ensure!(Some(action) != *self.deny.lock().unwrap(), "{PRIVATE}");
        Ok(())
    }
}

async fn start(home: &Path, policy: Arc<Policy>) -> Result<(DaemonFixture, Client)> {
    let host =
        DaemonFixture::start(home, serve_with_policy(home.to_owned(), None, None, policy)).await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let client = Client::connect(
        &format!("ws://{}/ws", host.endpoint.listen),
        Auth::Local(token),
    )
    .await?;
    Ok((host, client))
}

async fn wire(client: &mut Client, kind: &str, id: &str, mut args: Value) -> Result<Value> {
    args["type"] = json!(kind);
    args["requestId"] = json!(id);
    client.send_session(args).await?;
    timeout(Duration::from_secs(15), async {
        loop {
            let frame = client.recv().await?;
            if frame["type"] == "session" && frame["message"]["payload"]["requestId"] == id {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await?
}

fn assert_denied(reply: &Value, method: &str) {
    assert_eq!(reply["type"], "rpc_error", "{reply}");
    assert_eq!(reply["payload"]["requestType"], method);
    assert_eq!(reply["payload"]["code"], "access_denied");
    assert!(!reply.to_string().contains(PRIVATE));
    assert!(reply["payload"].get("directoryPath").is_none());
}

fn checked(policy: &Policy, path: &Path, methods: &[&str]) {
    let scope = json!({"cwd":path,"repoRoot":path});
    let calls = policy.take_calls();
    assert_eq!(
        calls,
        methods
            .iter()
            .map(|method| (method.to_string(), scope.clone()))
            .collect::<Vec<_>>()
    );
}

async fn assert_empty(client: &mut Client) -> Result<()> {
    assert_eq!(client.request("project.list", json!({})).await?, json!([]));
    assert_eq!(
        client.request("workspace.list", json!({})).await?,
        json!([])
    );
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
#[tokio::test]
async fn both_clone_protocols_check_the_real_destination_before_writing() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let home = root.join("host");
    let parent = root.join("new-parent");
    let checkout = parent.join("example");
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(Policy::default());
    let (host, mut client) = start(&home, policy.clone()).await?;
    let args = json!({"repo":"fixture/example","cloneProtocol":"https","targetDirectory":parent,
                      "cwd":home, "repoRoot":home, "projectId":"spoofed"});
    for action in [
        "project.clone",
        "project.github.clone.request",
        "project.create",
        "file.write",
        "project.list.request",
    ] {
        policy.deny(Some(action));
        let cli = client
            .request("project.clone", args.clone())
            .await
            .unwrap_err();
        assert_eq!(cli.to_string(), "Project clone access denied");
        let reply = wire(
            &mut client,
            "project.github.clone.request",
            "denied",
            args.clone(),
        )
        .await?;
        assert_eq!(reply["type"], "project.github.clone.response");
        assert_eq!(reply["payload"]["error"], "Project clone access denied");
        assert!(reply["payload"]["project"].is_null());
        let calls = policy.take_calls();
        assert!(!calls.is_empty());
        assert!(calls.iter().all(|(_, input)| input
            == &json!({"cwd":checkout, "repoRoot":checkout,"repo":"fixture/example"})));
        assert!(!parent.exists());
    }
    policy.deny(None);
    assert_empty(&mut client).await?;
    host.stop(&mut client).await
}

#[tokio::test]
async fn onboarding_uses_canonical_resources_and_cannot_bypass_policy() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let home = root.join("host");
    let outside = root.join("projects");
    let checkout = outside.join("checkout");
    let alias = root.join("alias");
    fs::create_dir(&outside)?;
    fs::create_dir(&checkout)?;
    symlink(&checkout, &alias)?;
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(Policy::default());
    let (host, mut client) = start(&home, policy.clone()).await?;
    let attempts = [
        (ADD, ADD, vec![ADD]),
        (ADD, "project.create", vec![ADD, "project.create"]),
        (
            OPEN,
            "workspace.create",
            vec![OPEN, "project.create", "workspace.create"],
        ),
        (
            CREATE,
            "file.write",
            vec![CREATE, "project.create", "file.write"],
        ),
    ];
    let target = outside.join("new");
    for (i, (method, deny, expected)) in attempts.into_iter().enumerate() {
        policy.deny(Some(deny));
        let scope = if method == CREATE { &target } else { &checkout };
        let args = if method == CREATE {
            json!({"parentPath":outside,"name":"new","cwd":checkout,"repoRoot":checkout,"projectId":"spoofed"})
        } else {
            json!({"cwd":alias,"repoRoot":home,"workspaceId":"spoofed","projectId":"spoofed"})
        };
        let reply = wire(&mut client, method, &format!("denied-{i}"), args).await?;
        assert_denied(&reply, method);
        checked(&policy, scope, &expected);
        assert!(!target.exists());
        assert_eq!(fs::read_dir(&checkout)?.count(), 0);
        assert_empty(&mut client).await?;
    }
    policy.deny(None);

    let private_alias = root.join("private-alias");
    symlink(home.join("data"), &private_alias)?;
    let reply = wire(
        &mut client,
        ADD,
        "private-add",
        json!({"cwd":private_alias}),
    )
    .await?;
    assert_eq!(reply["payload"]["errorCode"], "directory_not_found");
    assert!(reply["payload"]["project"].is_null());
    let reply = wire(&mut client, OPEN, "private-open", json!({"cwd":root})).await?;
    assert_eq!(reply["payload"]["errorCode"], "directory_not_found");
    assert!(reply["payload"]["workspace"].is_null());
    let reply = wire(
        &mut client,
        CREATE,
        "private-create",
        json!({"parentPath":home.join("logs"),"name":"denied"}),
    )
    .await?;
    assert_denied(&reply, CREATE);
    assert!(!home.join("logs/denied").exists());
    assert!(policy.take_calls().is_empty());
    assert_empty(&mut client).await?;

    let added = wire(
        &mut client,
        ADD,
        "allowed-add",
        json!({"cwd":alias,"repoRoot":home}),
    )
    .await?;
    assert_eq!(added["type"], "project.add.response");
    assert!(added["payload"]["error"].is_null());
    assert_eq!(
        added["payload"]["project"]["projectRootPath"],
        json!(checkout)
    );
    checked(
        &policy,
        &checkout,
        &[ADD, "project.create", ADD, "project.create"],
    );
    assert!(
        client
            .request("workspace.list", json!({}))
            .await?
            .as_array()
            .context("workspaces")?
            .is_empty()
    );

    let opened = wire(
        &mut client,
        OPEN,
        "allowed-open",
        json!({"cwd":alias,"repoRoot":home}),
    )
    .await?;
    assert_eq!(opened["type"], "open_project_response");
    assert!(opened["payload"]["error"].is_null());
    assert_eq!(
        opened["payload"]["workspace"]["workspaceDirectory"],
        json!(checkout)
    );
    checked(
        &policy,
        &checkout,
        &[
            OPEN,
            "project.create",
            "workspace.create",
            OPEN,
            "project.create",
            "workspace.create",
        ],
    );
    assert_eq!(fs::read_dir(checkout)?.count(), 0);
    host.stop(&mut client).await
}

#[tokio::test]
async fn directory_receipt_survives_restart_without_recreating_or_bypassing_policy() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let home = root.join("host");
    let parent = root.join("projects");
    fs::create_dir(&parent)?;
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(Policy::default());
    let (host, mut client) = start(&home, policy.clone()).await?;
    let request = json!({"parentPath":parent,"name":"project","cwd":home,"repoRoot":home});
    let first = wire(&mut client, CREATE, "create", request.clone()).await?;
    assert_eq!(first["type"], "project.create_directory.response");
    assert!(first["payload"]["error"].is_null(), "{first}");
    let directory = parent.join("project");
    assert_eq!(first["payload"]["directoryPath"], json!(directory));
    assert_eq!(
        first["payload"]["project"]["projectRootPath"],
        json!(directory)
    );
    let id = first["payload"]["project"]["projectId"]
        .as_str()
        .context("project ID")?;
    fs::write(directory.join("marker"), "preserve")?;
    assert!(
        client
            .request("workspace.list", json!({}))
            .await?
            .as_array()
            .context("workspaces")?
            .is_empty()
    );
    host.stop(&mut client).await?;
    policy.take_calls();

    let (host, mut client) = start(&home, policy.clone()).await?;
    policy.deny(Some("file.write"));
    assert_denied(
        &wire(&mut client, CREATE, "create", request.clone()).await?,
        CREATE,
    );
    checked(
        &policy,
        &directory,
        &[CREATE, "project.create", "file.write"],
    );
    policy.deny(None);
    let replay = wire(&mut client, CREATE, "create", request).await?;
    assert_eq!(replay["type"], "project.create_directory.response");
    assert!(replay["payload"]["error"].is_null(), "{replay}");
    assert_eq!(replay["payload"]["project"]["projectId"], id);
    assert_eq!(replay["payload"]["directoryPath"], json!(directory));
    assert_eq!(fs::read_to_string(directory.join("marker"))?, "preserve");
    let changed = wire(
        &mut client,
        CREATE,
        "create",
        json!({"parentPath":parent,"name":"other"}),
    )
    .await?;
    assert_eq!(changed["payload"]["errorCode"], "registration_failed");
    assert!(!parent.join("other").exists());
    assert_eq!(
        client
            .request("project.list", json!({}))
            .await?
            .as_array()
            .context("projects")?
            .len(),
        1
    );
    assert_eq!(
        client.request("workspace.list", json!({})).await?,
        json!([])
    );
    host.stop(&mut client).await
}
