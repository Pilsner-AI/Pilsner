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
use pilsner_host_links::{Owner, Registry, RelayEndpoint, Scope};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::timeout;

const SERVER: &str = "srv_paired_fixture";
// Registry reads and commits may queue behind other jobs on the shared runner.
// Keep the protocol's own ACK expiry and the no-delivery checks independent.
const REGISTRY_TIMEOUT: Duration = Duration::from_secs(30);
const PRIVATE: [&str; 6] = [
    "fixture-password",
    "unpublished-pairing-secret",
    "dev_synthetic_private",
    "ws://127.0.0.1:1/ws",
    "private policy denial",
    "private-key-fixture",
];

#[derive(Default)]
struct Policy {
    revoke: AtomicBool,
    deny_probe: AtomicBool,
    deny_route: AtomicBool,
    deny_add: AtomicBool,
    deny_list: AtomicBool,
    deny_mutations: AtomicBool,
    mutations: Mutex<Vec<Value>>,
}

impl AccessPolicy for Policy {
    fn authorize(
        &self,
        _origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        if method == "host.directory" {
            ensure!(!self.revoke.load(Ordering::SeqCst), "private policy denial");
        }
        if method == "hosts.route.open.request" && !input.is_null() {
            ensure!(
                input == &json!({"serverId":SERVER}),
                "unexpected route context"
            );
            ensure!(
                !self.deny_route.load(Ordering::SeqCst),
                "private policy denial"
            );
        }
        if matches!(
            method,
            "hosts.add.request" | "hosts.invitation.review.request"
        ) && !input.is_null()
        {
            ensure!(
                input == &json!({"serverId":SERVER}),
                "unexpected pairing context"
            );
            ensure!(
                !self.deny_add.load(Ordering::SeqCst),
                "private policy denial"
            );
        }
        if method == "hosts.probe.request" && !input.is_null() {
            ensure!(
                input == &json!({"serverId":SERVER}),
                "unexpected probe context"
            );
            ensure!(
                !self.deny_probe.load(Ordering::SeqCst),
                "private policy denial"
            );
        }
        if method == "hosts.list.request" {
            ensure!(
                !self.deny_list.load(Ordering::SeqCst),
                "private policy denial"
            );
        }
        if matches!(method, "hosts.update.request" | "hosts.remove.request")
            && !input["serverId"].is_null()
        {
            self.mutations.lock().unwrap().push(input.clone());
            ensure!(
                input == &json!({"serverId":SERVER}),
                "unexpected policy input"
            );
            ensure!(
                !self.deny_mutations.load(Ordering::SeqCst),
                "private policy denial"
            );
        }
        Ok(())
    }
}

fn seed(path: &Path) -> Result<()> {
    drop(Registry::open(path)?);
    // The daemon crate has no direct SQLite dependency. Seed only the fixture's
    // new registry; all reads and mutations under test still use the daemon.
    let status = Command::new("python3")
        .args(["-I", "-B", "-c", r#"
import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    db.execute("INSERT INTO hosts(id,relay,key,device_id,scope,secret,label,metadata) VALUES(?,?,?,?,?,?,?,?)",
      ('srv_paired_fixture','ws://127.0.0.1:1/ws',b'private-key-fixture'.ljust(32, b'_'),'dev_synthetic_private',
       'observe','unpublished-pairing-secret','Synthetic neighbor','{"old":"replace me"}'))
"#])
        .arg(path.join("registry.db"))
        .status()
        .context("seed synthetic registry using Python 3 sqlite3")?;
    ensure!(status.success(), "could not seed fixture registry");
    Ok(())
}

fn redacted(value: &Value) {
    let raw = value.to_string();
    for secret in PRIVATE {
        assert!(!raw.contains(secret), "response exposed a private field");
    }
}

async fn request(client: &mut Client, mut body: Value) -> Result<Value> {
    let id = uuid::Uuid::new_v4().to_string();
    let method = body["type"]
        .as_str()
        .context("missing request type")?
        .to_owned();
    body["requestId"] = json!(id);
    client.send_session(body).await?;
    timeout(REGISTRY_TIMEOUT, async {
        loop {
            let envelope = client.recv().await?;
            redacted(&envelope);
            if envelope["message"]["payload"]["requestId"] == id {
                return Ok(envelope["message"].clone());
            }
        }
    })
    .await
    .with_context(|| format!("no reply for {method} within {REGISTRY_TIMEOUT:?}"))?
}

fn refused(frame: &Value, kind: &str, code: Option<&str>) {
    assert_eq!(frame["type"], "rpc_error");
    let body = &frame["payload"];
    assert_eq!(body["requestType"], kind);
    if let Some(code) = code {
        assert_eq!(body["code"], code);
    }
    assert!(body.get("directory").is_none() && body.get("host").is_none());
    let encoded = frame.to_string();
    assert!(!encoded.contains("Synthetic neighbor") && !encoded.contains("Renamed neighbor"));
}

#[tokio::test]
async fn paired_hosts_owner_policy_and_socket_observation_revocation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    init_home(&home)?;
    let registry = home.join("identities/links");
    fs::create_dir_all(registry.parent().unwrap())?;
    seed(&registry)?;
    let password_file = dir.path().join("password");
    fs::write(&password_file, PRIVATE[0])?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|id| (id.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","passwordFile":password_file,"providers":providers
        }))?,
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token.clone())).await?;
    let mut visitor = Client::connect(&url, Auth::Password(PRIVATE[0].into())).await?;
    let mut observer = Client::connect(&url, Auth::Local(token.clone())).await?;
    let mut sibling = Client::connect(&url, Auth::Local(token.clone())).await?;
    policy.deny_list.store(true, Ordering::SeqCst);
    let blocked = Client::connect(&url, Auth::Local(token.clone())).await?;
    policy.deny_list.store(false, Ordering::SeqCst);
    assert_eq!(owner.info["features"]["pilsnerPairedHosts"], true);
    assert_eq!(owner.info["features"]["pilsnerPairedHostProbe"], true);
    assert_eq!(owner.info["features"]["pilsnerPairedHostRoutes"], true);
    assert_eq!(owner.info["features"]["pilsnerPairedHostJoin"], true);
    for client in [&visitor, &blocked] {
        assert_ne!(client.info["features"]["pilsnerPairedHostRoutes"], true);
        assert_ne!(client.info["features"]["pilsnerPairedHostJoin"], true);
        assert_ne!(client.info["features"]["pilsnerPairedHosts"], true);
        assert_ne!(client.info["features"]["pilsnerPairedHostProbe"], true);
    }
    let list = json!({"type":"hosts.list.request"});
    let observe = json!({"type":"hosts.list.request","observe":true});
    let listed = request(&mut owner, list.clone()).await?;
    assert_eq!(listed["type"], "hosts.list.response");
    assert!(listed["payload"].get("subscriptionId").is_none());
    let hosts = listed["payload"]["directory"]["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0]["serverId"], SERVER);
    assert_eq!(hosts[0]["metadata"], json!({"old":"replace me"}));
    let id = hosts[0]["registrationId"].as_str().unwrap();
    assert_ne!(id, SERVER);
    let update = json!({"type":"hosts.update.request","registrationId":id,
        "patch":{"label":"Renamed neighbor","metadata":{"region":"fixture"},"enabled":false}});
    let remove = json!({"type":"hosts.remove.request","registrationId":id});
    let probe = json!({"type":"hosts.probe.request","registrationId":id});
    let route = json!({"type":"hosts.route.open.request","serverId":SERVER,"scopeId":"fixture"});
    let file = registry.join("registry.db");
    let before = fs::read(&file)?;
    for body in [&observe, &update, &remove, &probe, &route] {
        refused(
            &request(&mut visitor, body.clone()).await?,
            body["type"].as_str().unwrap(),
            Some("forbidden"),
        );
    }
    policy.deny_probe.store(true, Ordering::SeqCst);
    refused(
        &request(&mut owner, probe.clone()).await?,
        "hosts.probe.request",
        Some("forbidden"),
    );
    policy.deny_probe.store(false, Ordering::SeqCst);
    policy.deny_route.store(true, Ordering::SeqCst);
    refused(
        &request(&mut owner, route.clone()).await?,
        "hosts.route.open.request",
        Some("forbidden"),
    );
    policy.deny_route.store(false, Ordering::SeqCst);
    let mut supplied_address = route;
    supplied_address["url"] = json!(PRIVATE[3]);
    refused(
        &request(&mut owner, supplied_address).await?,
        "hosts.route.open.request",
        Some("invalid_request"),
    );
    refused(
        &request(
            &mut owner,
            json!({"type":"hosts.probe.request","registrationId":id,"url":PRIVATE[3]}),
        )
        .await?,
        "hosts.probe.request",
        Some("invalid_request"),
    );
    policy.deny_mutations.store(true, Ordering::SeqCst);
    for body in [&update, &remove] {
        refused(
            &request(&mut owner, body.clone()).await?,
            body["type"].as_str().unwrap(),
            Some("forbidden"),
        );
    }
    assert_eq!(fs::read(&file)?, before);
    assert_eq!(
        *policy.mutations.lock().unwrap(),
        [json!({"serverId":SERVER}), json!({"serverId":SERVER})]
    );
    refused(
        &request(
            &mut owner,
            json!({"type":"hosts.add.request","input":{"connection":PRIVATE[1]}}),
        )
        .await?,
        "hosts.add.request",
        Some("unsupported_capability"),
    );
    assert_eq!(fs::read(&file)?, before);

    let link = json!({"type":"hosts.link.open.request","channelId":"fixture","flowControl":true});
    refused(
        &request(&mut visitor, link.clone()).await?,
        "hosts.link.open.request",
        Some("forbidden"),
    );
    let opened = request(&mut owner, link).await?;
    assert_eq!(opened["type"], "hosts.link.open.response");
    assert_eq!(opened["payload"]["flowControl"], true);
    let route = opened["payload"]["routeId"]
        .as_str()
        .context("missing link route")?;
    let mut browser_errors = Vec::new();
    for (client, code) in [(&mut owner, "forbidden"), (&mut visitor, "forbidden")] {
        let registration = request(client, json!({
            "type":"browser.host.register.request","hostKind":"desktop","supportedCommands":["list_tabs"]
        })).await?;
        refused(&registration, "browser.host.register.request", Some(code));
        assert!(registration["payload"].get("subscriptionId").is_none());
        browser_errors.push(registration);
    }
    let send_route = |payload: Value| {
        json!({
            "type":"hosts.route.frame.request","routeId":route,"data":payload.to_string(),"binary":false
        })
    };
    let hello =
        json!({"type":"hello","clientId":"link-client","protocolVersion":1,"clientType":"cli"});
    sibling.send_session(send_route(hello.clone())).await?;
    sibling
        .send_session(json!({"type":"hosts.link.ack.request","routeId":route,"sequence":1}))
        .await?;
    assert!(
        timeout(Duration::from_millis(100), sibling.recv())
            .await
            .is_err()
    );
    owner.send_session(send_route(hello)).await?;
    let ready = route_event(&mut owner, route).await?;
    assert_eq!(ready["type"], "hosts.route.frame");
    let reply: Value = serde_json::from_str(ready["payload"]["data"].as_str().unwrap())?;
    assert_eq!(
        reply["message"]["payload"]["serverId"],
        owner.info["serverId"]
    );
    ack(&mut owner, route, 1).await?;
    owner
        .send_session(send_route(json!({"type":"session","message":{
            "type":"fetch_workspaces_request","requestId":"cross-link-read"
        }})))
        .await?;
    let read = route_event(&mut owner, route).await?;
    let reply: Value = serde_json::from_str(read["payload"]["data"].as_str().unwrap())?;
    assert_eq!(reply["message"]["type"], "fetch_workspaces_response");
    ack(&mut owner, route, 2).await?;
    owner
        .send_session(send_route(json!({"type":"session","message":{
            "type":"hosts.link.open.request","requestId":"nested","channelId":"nested"
        }})))
        .await?;
    let denied = route_event(&mut owner, route).await?;
    let inner: Value = serde_json::from_str(denied["payload"]["data"].as_str().unwrap())?;
    refused(
        &inner["message"],
        "hosts.link.open.request",
        Some("unsupported_capability"),
    );
    policy.revoke.store(true, Ordering::SeqCst);
    owner
        .send_session(send_route(json!({"type":"ping"})))
        .await?;
    let revoked = route_event(&mut owner, route).await?;
    assert_eq!(revoked["type"], "hosts.route.closed");
    assert_eq!(revoked["payload"]["code"], "permission_denied");
    policy.revoke.store(false, Ordering::SeqCst);
    request(
        &mut owner,
        json!({"type":"subscription.release.request","subscriptionId":route}),
    )
    .await?;
    owner
        .send_session(send_route(json!({"type":"ping"})))
        .await?;
    assert!(
        timeout(Duration::from_millis(100), route_event(&mut owner, route))
            .await
            .is_err()
    );
    if let Some(path) = std::env::var_os("PILSNER_HOST_LINK_CAPTURE") {
        fs::write(
            path,
            serde_json::to_vec(&json!({
                "opened":opened,"ready":ready,"read":read,"nested":denied,"revoked":revoked,
                "browserErrors":browser_errors
            }))?,
        )?;
    }
    exercise_flow(&url, &token, &policy).await?;

    let sub = |frame: &Value| {
        frame["payload"]["subscriptionId"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let subscription = sub(&request(&mut observer, observe.clone()).await?);
    let other = sub(&request(&mut sibling, observe).await?);
    assert_ne!(subscription, other);
    let released = request(
        &mut sibling,
        json!({"type":"subscription.release.request","subscriptionId":other}),
    )
    .await?;
    assert_eq!(released["type"], "subscription.release.response");
    policy.deny_mutations.store(false, Ordering::SeqCst);
    let updated = request(&mut owner, update).await?;
    assert_eq!(updated["type"], "hosts.update.response");
    assert_eq!(
        updated["payload"]["host"]["metadata"],
        json!({"region":"fixture"})
    );
    assert_eq!(updated["payload"]["host"]["enabled"], false);
    refused(
        &request(&mut owner, probe.clone()).await?,
        "hosts.probe.request",
        Some("host_disabled"),
    );
    let change = timeout(REGISTRY_TIMEOUT, observer.recv())
        .await
        .context("missing update on the retained host directory subscription")??;
    redacted(&change);
    assert_eq!(change["message"]["type"], "hosts.changed");
    assert_eq!(change["message"]["payload"]["subscriptionId"], subscription);
    assert_eq!(
        change["message"]["payload"]["directory"]["hosts"][0],
        updated["payload"]["host"]
    );

    policy.revoke.store(true, Ordering::SeqCst);
    let closed = timeout(Duration::from_secs(8), observer.recv())
        .await
        .context("host directory observation did not close after revocation")?;
    assert!(closed.is_err(), "revoked observation remained connected");
    for socket in [&mut owner, &mut sibling] {
        refused(
            &request(socket, list.clone()).await?,
            "hosts.list.request",
            Some("forbidden"),
        );
    }
    policy.revoke.store(false, Ordering::SeqCst);
    let removed = request(&mut owner, remove).await?;
    assert_eq!(removed["type"], "hosts.remove.response");
    assert!(Registry::summaries(&registry)?.is_empty());
    refused(
        &request(&mut owner, probe).await?,
        "hosts.probe.request",
        Some("host_unknown"),
    );
    // A review never contacts the relay or exposes its private path. Policy
    // can still change after the owner has seen the target and before adding it.
    let remote = Owner::open(&dir.path().join("remote"), SERVER)?;
    let relay = RelayEndpoint::parse("ws://127.0.0.1:1/private-key-fixture")?;
    let invite = remote.invite(&relay, Scope::Observe, Duration::from_secs(180))?;
    let preview = json!({"type":"hosts.invitation.review.request", "invitation":invite});
    refused(
        &request(&mut visitor, preview.clone()).await?,
        "hosts.invitation.review.request",
        Some("forbidden"),
    );
    let review = request(&mut owner, preview).await?;
    assert_eq!(review["type"], "hosts.invitation.review.response");
    assert_eq!(review["payload"]["relayOrigin"], "ws://127.0.0.1:1");
    assert!(!review.to_string().contains(&invite));
    let confirm = json!({"type":"hosts.add.request","input":{
        "connection":review["payload"]["reviewId"],"deviceName":"fixture-reader"
    }});
    policy.deny_add.store(true, Ordering::SeqCst);
    refused(
        &request(&mut owner, confirm.clone()).await?,
        "hosts.add.request",
        Some("forbidden"),
    );
    policy.deny_add.store(false, Ordering::SeqCst);
    refused(
        &request(&mut owner, confirm).await?,
        "hosts.add.request",
        Some("review_expired"),
    );
    assert!(Registry::summaries(&registry)?.is_empty());
    assert!(remote.devices()?.is_empty());
    daemon.stop(&mut owner).await
}

async fn ack(client: &mut Client, route: &str, sequence: u64) -> Result<()> {
    client
        .send_session(json!({"type":"hosts.link.ack.request","routeId":route,"sequence":sequence}))
        .await
}

async fn link(client: &mut Client, scope: &str, flow: bool) -> Result<String> {
    let opened = request(
        client,
        json!({
            "type":"hosts.link.open.request","channelId":scope,"flowControl":flow,
        }),
    )
    .await?;
    assert_eq!(opened["type"], "hosts.link.open.response");
    assert_eq!(
        opened["payload"]["flowControl"],
        if flow { Value::Bool(true) } else { Value::Null }
    );
    Ok(opened["payload"]["routeId"]
        .as_str()
        .context("missing link route")?
        .to_owned())
}

async fn feed(client: &mut Client, route: &str, data: Value) -> Result<()> {
    client.send_session(json!({
        "type":"hosts.route.frame.request","routeId":route,"data":data.to_string(),"binary":false,
    })).await
}

async fn hello(client: &mut Client, route: &str) -> Result<()> {
    feed(
        client,
        route,
        json!({"type":"hello","clientId":"flow","clientType":"cli","protocolVersion":1}),
    )
    .await?;
    assert_eq!(
        route_event(client, route).await?["type"],
        "hosts.route.frame"
    );
    Ok(())
}

async fn exercise_flow(url: &str, token: &str, policy: &Policy) -> Result<()> {
    let mut client = Client::connect(url, Auth::Local(token.into())).await?;
    let held = link(&mut client, "held", true).await?;
    let sibling = link(&mut client, "sibling", false).await?;
    hello(&mut client, &held).await?;
    hello(&mut client, &sibling).await?;

    feed(&mut client, &held, json!({"type":"ping"})).await?;
    ack(&mut client, &held, 2).await?; // Future credit cannot acknowledge delivery 1.
    feed(&mut client, &sibling, json!({"type":"ping"})).await?;
    let next = timeout(Duration::from_secs(2), client.recv())
        .await
        .context("waiting for sibling pong while first link held credit")??;
    assert_eq!(next["message"]["payload"]["subscriptionId"], sibling);
    assert!(
        timeout(Duration::from_millis(120), client.recv())
            .await
            .is_err()
    );
    ack(&mut client, &held, 1).await?;
    assert_eq!(
        route_event(&mut client, &held).await?["payload"]["data"],
        "{\"type\":\"pong\"}"
    );

    ack(&mut client, &held, 1).await?; // A duplicate does not replenish credit.
    for _ in 0..5 {
        feed(&mut client, &held, json!({"type":"ping"})).await?;
    }
    let closed = route_event(&mut client, &held).await?;
    assert_eq!(closed["type"], "hosts.route.closed");
    assert_eq!(closed["payload"]["code"], "resource_limit");
    feed(&mut client, &sibling, json!({"type":"ping"})).await?;
    assert_eq!(
        route_event(&mut client, &sibling).await?["type"],
        "hosts.route.frame"
    );

    let eventually = link(&mut client, "held", true).await?;
    assert_ne!(eventually, held);
    hello(&mut client, &eventually).await?;
    let timed_out = route_event(&mut client, &eventually).await?;
    assert_eq!(timed_out["type"], "hosts.route.closed");
    assert_eq!(timed_out["payload"]["code"], "resource_limit");

    let revoked = link(&mut client, "revoked", true).await?;
    hello(&mut client, &revoked).await?;
    policy.revoke.store(true, Ordering::SeqCst);
    let closed = route_event(&mut client, &revoked).await?;
    assert_eq!(closed["type"], "hosts.route.closed");
    assert_eq!(closed["payload"]["code"], "permission_denied");
    policy.revoke.store(false, Ordering::SeqCst);

    let old = link(&mut client, "reconnect", true).await?;
    hello(&mut client, &old).await?;
    client.close().await?;
    let mut replacement = Client::connect(url, Auth::Local(token.into())).await?;
    let fresh = link(&mut replacement, "reconnect", true).await?;
    assert_ne!(old, fresh);
    hello(&mut replacement, &fresh).await?;
    feed(&mut replacement, &fresh, json!({"type":"ping"})).await?;
    ack(&mut replacement, &old, 1).await?;
    feed(&mut replacement, &old, json!({"type":"ping"})).await?;
    assert!(
        timeout(Duration::from_millis(120), replacement.recv())
            .await
            .is_err()
    );
    ack(&mut replacement, &fresh, 1).await?;
    assert_eq!(
        route_event(&mut replacement, &fresh).await?["type"],
        "hosts.route.frame"
    );
    replacement.close().await?;
    Ok(())
}

async fn route_event(client: &mut Client, route: &str) -> Result<Value> {
    timeout(Duration::from_secs(8), async {
        loop {
            let frame = client.recv().await?;
            redacted(&frame);
            if frame["message"]["payload"]["subscriptionId"] == route {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await
    .context("expected route delivery or close within eight seconds")?
}
