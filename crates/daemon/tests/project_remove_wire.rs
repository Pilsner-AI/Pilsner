//! Project removal stays local and reports a cursor-safe directory change.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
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
use tokio::time::timeout;

#[derive(Default)]
struct Policy {
    deny_exact_list: AtomicBool,
    deny_delete: AtomicBool,
    deny_remove: AtomicBool,
    deny_at_commit: AtomicUsize,
    delay: Mutex<Option<Delay>>,
    delayed_checks: AtomicUsize,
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
        ensure!(!denied, "private policy fixture detail");
        Ok(())
    }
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
