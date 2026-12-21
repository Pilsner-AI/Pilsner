//! Project removal stays local and reports a cursor-safe directory change.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpStream, sync::oneshot, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

#[derive(Default)]
struct Policy {
    deny_exact_list: AtomicBool,
    deny_delete: AtomicBool,
    deny_remove: AtomicBool,
    deny_at_commit: AtomicUsize,
    delay: Mutex<Option<Delay>>,
    delayed_checks: AtomicUsize,
    revoked_live_check: Mutex<Option<oneshot::Sender<Value>>>,
}

struct Delay {
    entered: tokio::sync::oneshot::Sender<()>,
    resume: std::sync::mpsc::Receiver<()>,
}

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, action: &str, args: &Value) -> Result<()> {
        if action == "project.list.request"
            && args["requestId"] == "delayed"
            // The request gate sees it first; the list checks again after observation.
            && self.delayed_checks.fetch_add(1, Ordering::SeqCst) == 1
            && let Some(delay) = self.delay.lock().unwrap().take()
        {
            delay.entered.send(()).unwrap();
            delay.resume.recv_timeout(Duration::from_secs(5))?;
        }
        let denied = match action {
            "project.delete" => self.deny_delete.load(Ordering::SeqCst),
            "project.remove.request" => {
                self.deny_remove.load(Ordering::SeqCst)
                    || self
                        .deny_at_commit
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                        == Ok(1)
            }
            "project.list.request" if args["projectId"].is_string() => {
                self.deny_exact_list.load(Ordering::SeqCst)
            }
            _ => false,
        };
        if denied
            && action == "project.list.request"
            && let Some(signal) = self.revoked_live_check.lock().unwrap().take()
        {
            let _ = signal.send(args["projectId"].clone());
        }
        ensure!(!denied, "private policy fixture detail");
        Ok(())
    }
}

struct LegacyWire(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl LegacyWire {
    async fn connect(listen: &str, token: &str) -> Result<Self> {
        let (socket, _) = connect_async(format!("ws://{listen}/ws")).await?;
        let mut wire = Self(socket);
        wire.send(json!({
            "type":"hello","protocolVersion":1,"clientId":"legacy-project-watcher","clientType":"browser",
            "auth":{"kind":"localCredential","token":token},"capabilities":{"project_updates":true}
        })).await?;
        assert_eq!(wire.receive().await?["payload"]["status"], "server_info");
        Ok(wire)
    }

    async fn send(&mut self, frame: Value) -> Result<()> {
        self.0.send(Message::Text(frame.to_string().into())).await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<Value> {
        timeout(Duration::from_secs(10), async {
            while let Some(frame) = self.0.next().await {
                let Message::Text(text) = frame? else {
                    continue;
                };
                ensure!(
                    !text.contains("private policy fixture detail"),
                    "project policy detail leaked"
                );
                let frame: Value = serde_json::from_str(&text)?;
                if frame["type"] == "session" {
                    return Ok(frame["message"].clone());
                }
            }
            anyhow::bail!("legacy project socket closed")
        })
        .await
        .context("waiting for legacy project socket frame")?
    }

    async fn project_event(&mut self) -> Result<Value> {
        timeout(Duration::from_secs(10), async {
            loop {
                let frame = self.receive().await?;
                if frame["type"] == "project.update" {
                    let payload = frame["payload"].clone();
                    assert!(!payload.as_object().unwrap().contains_key("subscriptionId"));
                    return Ok(payload);
                }
            }
        })
        .await
        .context("legacy project_updates opt-in did not receive a project push")?
    }

    async fn ping_without_project_event(&mut self, request_id: &str) -> Result<()> {
        self.send(json!({"type":"session","message":{"type":"ping","requestId":request_id}}))
            .await?;
        timeout(Duration::from_secs(10), async {
            loop {
                let frame = self.receive().await?;
                assert_ne!(
                    frame["type"], "project.update",
                    "revoked project update leaked"
                );
                if frame["type"] == "pong" && frame["payload"]["requestId"] == request_id {
                    return Ok(());
                }
            }
        })
        .await
        .context("legacy project socket did not answer ping after revocation")?
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_project_updates_are_untagged_and_recheck_permission() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let checkout = temp.path().join("project");
    fs::create_dir(&checkout)?;
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut writer = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(token.clone()),
    )
    .await?;
    let mut watcher = LegacyWire::connect(&daemon.endpoint.listen, &token).await?;

    let project = writer
        .request("project.create", json!({"cwd":checkout}))
        .await?;
    let id = &project["id"];
    let added = watcher
        .project_event()
        .await
        .context("legacy project upsert missing")?;
    assert_eq!(added["kind"], "upsert");
    assert_eq!(added["project"]["projectId"], *id);
    writer
        .request("project.delete", json!({"projectId":id}))
        .await?;
    let removed = watcher
        .project_event()
        .await
        .context("legacy project removal missing")?;
    assert_eq!(removed["kind"], "remove");
    assert_eq!(removed["projectId"], *id);
    assert_eq!(removed["generation"], added["generation"]);
    assert!(removed["seq"].as_u64() > added["seq"].as_u64());

    // A previously observed project has a live directory version. Deleting
    // a never-visible project need not produce a tombstone at all.
    let visible = writer
        .request("project.create", json!({"cwd":checkout}))
        .await?;
    assert_eq!(
        watcher.project_event().await?["project"]["projectId"],
        visible["id"]
    );
    let hidden = temp.path().join("hidden");
    fs::create_dir(&hidden)?;
    policy.deny_exact_list.store(true, Ordering::SeqCst);
    let (seen, wait) = oneshot::channel();
    *policy.revoked_live_check.lock().unwrap() = Some(seen);
    let next = writer
        .request("project.create", json!({"cwd":hidden}))
        .await?;
    assert_eq!(
        timeout(Duration::from_secs(10), wait)
            .await
            .context("legacy upsert did not recheck policy")??,
        next["id"]
    );
    watcher
        .ping_without_project_event("after-denied-upsert")
        .await?;

    let (seen, wait) = oneshot::channel();
    *policy.revoked_live_check.lock().unwrap() = Some(seen);
    writer
        .request("project.delete", json!({"projectId":visible["id"]}))
        .await?;
    assert_eq!(
        timeout(Duration::from_secs(10), wait)
            .await
            .context("legacy removal did not recheck policy")??,
        visible["id"]
    );
    watcher
        .ping_without_project_event("after-denied-removal")
        .await?;
    drop(watcher);
    daemon.stop(&mut writer).await
}

async fn frame(client: &mut Client, kind: &str) -> Result<Value> {
    timeout(Duration::from_secs(10), async {
        loop {
            let frame = client.recv().await?;
            if frame["message"]["type"] == kind || frame["message"]["type"] == "rpc_error" {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await?
}

async fn send(client: &mut Client, kind: &str, id: &str, mut args: Value) -> Result<()> {
    args["type"] = json!(kind);
    args["requestId"] = json!(id);
    client.send_session(args).await
}

async fn list(client: &mut Client, cursor: Value) -> Result<Value> {
    send(
        client,
        "project.list.request",
        "list",
        json!({"sync":cursor}),
    )
    .await?;
    Ok(frame(client, "project.list.response").await?["payload"].clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_updates_live_subscriber_and_reconnect_cursor() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let checkout = temp.path().join("project");
    fs::create_dir(&checkout)?;
    fs::write(checkout.join("fixture"), "kept")?;
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut writer = Client::connect(&url, Auth::Local(token.clone())).await?;
    let mut watcher = Client::connect(&url, Auth::Local(token.clone())).await?;

    let project = writer
        .request("project.create", json!({"cwd":checkout}))
        .await?;
    let id = &project["id"];
    let snapshot = list(&mut watcher, json!({})).await?;
    assert_eq!(snapshot["projects"][0]["projectId"], *id);
    let generation = &snapshot["sync"]["generation"];
    let head = snapshot["sync"]["headSeq"].as_u64().unwrap();
    send(
        &mut watcher,
        "session.events.set_subscription.request",
        "watch",
        json!({"events":["project.update"]}),
    )
    .await?;
    let subscription = frame(&mut watcher, "session.events.set_subscription.response").await?["payload"]["subscriptionId"].clone();

    policy.deny_delete.store(true, Ordering::SeqCst);
    send(
        &mut writer,
        "project.remove.request",
        "delete",
        json!({"projectId":id}),
    )
    .await?;
    let rejected = frame(&mut writer, "project.remove.response").await?;
    assert_eq!(rejected["payload"]["error"], "project deletion denied");
    assert!(!rejected.to_string().contains("private policy"));
    policy.deny_delete.store(false, Ordering::SeqCst);
    // The graphical action is separately revocable, including after admission.
    for initially_denied in [true, false] {
        policy.deny_remove.store(initially_denied, Ordering::SeqCst);
        policy.deny_at_commit.store(2, Ordering::SeqCst);
        send(
            &mut writer,
            "project.remove.request",
            "delete",
            json!({"projectId":id}),
        )
        .await?;
        let denied = frame(&mut writer, "project.remove.response").await?;
        assert_eq!(denied, rejected);
        assert_eq!(
            list(&mut watcher, json!({})).await?["projects"][0]["projectId"],
            *id
        );
    }
    let (entered, paused) = tokio::sync::oneshot::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    *policy.delay.lock().unwrap() = Some(Delay {
        entered,
        resume: wait,
    });
    send(
        &mut watcher,
        "project.list.request",
        "delayed",
        json!({"sync":{}}),
    )
    .await?;
    timeout(Duration::from_secs(5), paused).await??;
    send(
        &mut writer,
        "project.remove.request",
        "delete",
        json!({"projectId":id}),
    )
    .await?;
    resume.send(())?;
    let first_frame = timeout(Duration::from_secs(10), watcher.recv()).await??;
    assert_eq!(first_frame["message"]["type"], "project.list.response");
    assert_eq!(first_frame["message"]["payload"]["requestId"], "delayed");
    assert_eq!(
        first_frame["message"]["payload"]["projects"][0]["projectId"],
        *id
    );
    let reply = frame(&mut writer, "project.remove.response").await?;
    assert_eq!(
        reply["payload"],
        json!({"requestId":"delete","projectId":id,"accepted":true,"removedWorkspaceIds":[],"error":null})
    );
    let event = frame(&mut watcher, "project.update").await?;
    let update = &event["payload"];
    assert_eq!(
        update,
        &json!({"kind":"remove","projectId":id,"generation":generation,"seq":head+1,"subscriptionId":subscription})
    );

    send(
        &mut writer,
        "project.remove.request",
        "delete",
        json!({"projectId":id}),
    )
    .await?;
    assert_eq!(frame(&mut writer, "project.remove.response").await?, reply);
    watcher.close().await?;
    let mut watcher = Client::connect(&url, Auth::Local(token)).await?;
    let delta = list(
        &mut watcher,
        json!({"generation":generation,"afterSeq":head}),
    )
    .await?;
    assert_eq!(delta["projects"], json!([]));
    assert_eq!(delta["sync"]["removals"], json!([{"id":id,"seq":head+1}]));
    assert_eq!(list(&mut watcher, json!({})).await?["projects"], json!([]));
    // Delivery must re-check access for the exact removed project.
    let second = writer
        .request("project.create", json!({"cwd":checkout}))
        .await?;
    assert_ne!(second["id"], *id);
    list(&mut watcher, json!({})).await?;
    send(
        &mut watcher,
        "session.events.set_subscription.request",
        "watch-again",
        json!({"events":["project.update"]}),
    )
    .await?;
    frame(&mut watcher, "session.events.set_subscription.response").await?;
    policy.deny_exact_list.store(true, Ordering::SeqCst);
    assert!(
        writer
            .request("project.delete", json!({"projectId":second["id"]}))
            .await
            .is_ok()
    );
    assert!(
        timeout(
            Duration::from_millis(200),
            frame(&mut watcher, "project.update")
        )
        .await
        .is_err()
    );
    assert_eq!(list(&mut watcher, json!({})).await?["projects"], json!([]));
    assert_eq!(fs::read_to_string(checkout.join("fixture"))?, "kept");
    watcher.close().await?;
    daemon.stop(&mut writer).await
}
