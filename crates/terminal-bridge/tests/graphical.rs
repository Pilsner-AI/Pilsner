#![cfg(unix)]

use pilsner_terminal::{TerminalClient, TerminalError, WorkerDescriptor, serve_worker};
use pilsner_terminal_bridge::{Access, Frame, TerminalBridge, TerminalCatalog};
use serde_json::{Value, json};
use std::time::Duration;
use tempfile::TempDir;
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

struct Worker {
    root: TempDir,
    client: TerminalClient,
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<(), pilsner_terminal::TerminalError>>,
}

impl Worker {
    async fn start() -> Self {
        let root = TempDir::new().unwrap();
        let record = root.path().join("worker/descriptor.json");
        let (stop, wait) = oneshot::channel();
        let path = record.clone();
        let mut task = tokio::spawn(async move {
            serve_worker(&path, async {
                let _ = wait.await;
            })
            .await
        });
        let ready = async {
            loop {
                match WorkerDescriptor::read(&record) {
                    Ok(descriptor) => break descriptor,
                    Err(TerminalError::Io(error))
                        if error.kind() == std::io::ErrorKind::NotFound =>
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(error) => panic!("invalid terminal worker registration: {error}"),
                }
            }
        };
        let descriptor = tokio::select! {
            result = &mut task => panic!("terminal worker exited before registration: {result:?}"),
            result = timeout(Duration::from_secs(4), ready) => result.expect("terminal worker registration"),
        };
        // Authenticate with the same bounded handshake used by a reconnecting client.
        let client = tokio::select! {
            result = &mut task => panic!("terminal worker exited during authentication: {result:?}"),
            result = TerminalClient::connect(descriptor) => result.expect("authenticate terminal worker"),
        };
        Self {
            root,
            client,
            stop,
            task,
        }
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(4), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

fn payload<'a>(frame: &'a Frame, kind: &str) -> &'a Value {
    let Frame::Json(value) = frame else {
        panic!("expected JSON frame")
    };
    assert_eq!(value["type"], "session");
    assert_eq!(value["message"]["type"], kind);
    &value["message"]["payload"]
}

async fn until(bridge: &mut TerminalBridge, want: impl Fn(&Frame) -> bool) -> Frame {
    timeout(Duration::from_secs(5), async {
        loop {
            let frame = bridge.recv().await.unwrap();
            if want(&frame) {
                break frame;
            }
        }
    })
    .await
    .expect("terminal bridge event")
}

async fn output_contains(bridge: &mut TerminalBridge, slot: u8, token: &str) {
    timeout(Duration::from_secs(5), async {
        let mut data = Vec::new();
        while let Some(frame) = bridge.recv().await {
            if let Frame::Binary(b) = frame
                && b.starts_with(&[1, slot])
            {
                data.extend_from_slice(&b[2..]);
                if String::from_utf8_lossy(&data).contains(token) {
                    break;
                }
            }
        }
        assert!(String::from_utf8_lossy(&data).contains(token));
    })
    .await
    .expect("PTY output");
}

#[tokio::test]
async fn graphical_wire_controls_real_pty_and_preserves_process_across_connection_drop() {
    let worker = Worker::start().await;
    let cat = TerminalCatalog::default();
    let mut bridge = TerminalBridge::new(worker.client.clone(), cat.clone(), true);
    let workspace = worker.root.path();
    let list = json!({"type":"subscribe_terminals_request","workspaceId":"wks_x","requestId":"collection"});
    assert_eq!(TerminalBridge::json_access(&list), Some(Access::Read));
    let first = bridge.handle_json(&list, Some(workspace)).await.unwrap();
    assert_eq!(
        payload(&first[0], "terminals_changed")["terminals"],
        json!([])
    );

    let create = json!({"type":"create_terminal_request","cwd":workspace,"workspaceId":"wks_x",
        "name":"Testing console","size":{"rows":12,"cols":50},"command":"/bin/sh",
        "args":["-c","printf '\\033[31mready\\033[0m\\n'; while IFS= read -r line; do printf 'processed:%s\\n' \"$line\"; stty size; done"],
        "requestId":"create"});
    assert_eq!(TerminalBridge::json_access(&create), Some(Access::Write));
    let created = bridge.handle_json(&create, Some(workspace)).await.unwrap();
    let created = payload(&created[0], "create_terminal_response");
    assert_eq!(created["error"], Value::Null, "{created}");
    let id = created["terminal"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["terminal"]["name"], "Testing console");
    let changed = until(
        &mut bridge,
        |f| matches!(f,Frame::Json(v) if v["message"]["type"]=="terminals_changed"),
    )
    .await;
    assert_eq!(
        payload(&changed, "terminals_changed")["terminals"][0]["id"],
        id
    );

    let request = json!({"type":"subscribe_terminal_request","terminalId":id,"requestId":"attach",
        "restore":{"mode":"full-snapshot"}});
    let received = bridge.handle_json(&request, None).await.unwrap();
    let subscribed = payload(&received[0], "subscribe_terminal_response");
    let slot = subscribed["slot"].as_u64().unwrap() as u8;
    let sub = subscribed["subscriptionId"].as_str().unwrap();
    assert!(bridge.owns_subscription(sub));
    let Frame::Binary(meta) = &received[1] else {
        panic!("missing replay begin")
    };
    assert_eq!(&meta[..2], &[6, slot]);
    let meta: Value = serde_json::from_slice(&meta[2..]).unwrap();
    assert_eq!(meta, json!({"rows":12,"cols":50,"retainedHistoryLines":0}));
    assert_eq!(received.last(), Some(&Frame::Binary(vec![8, slot])));
    assert!(matches!(&received[2],Frame::Binary(data) if data.starts_with(&[7,slot])));

    let mut resize = vec![3, slot];
    resize.extend(br#"{"rows":20,"cols":90,"intent":"claim"}"#);
    assert_eq!(TerminalBridge::binary_access(&resize), Some(Access::Write));
    bridge.handle_binary(&resize).await.unwrap();
    let mut passive = vec![3, slot];
    passive.extend(br#"{"rows":21,"cols":91,"intent":"update"}"#);
    bridge.handle_binary(&passive).await.unwrap();
    let mut other = TerminalBridge::new(worker.client.clone(), cat.clone(), true);
    let update_from_nonowner = json!({"type":"terminal_input","terminalId":id,
        "message":{"type":"resize","rows":10,"cols":40,"intent":"update"}});
    other
        .handle_json(&update_from_nonowner, None)
        .await
        .unwrap();
    let mut input = vec![2, slot];
    input.extend(b"abc\n");
    bridge.handle_binary(&input).await.unwrap();
    output_contains(&mut bridge, slot, "21 91").await;
    let capture = bridge
        .handle_json(
            &json!({"type":"capture_terminal_request","terminalId":id,
        "requestId":"cap","start":0,"end":-1}),
            None,
        )
        .await
        .unwrap();
    let capture = payload(&capture[0], "capture_terminal_response");
    assert_eq!(capture["totalLines"], 21);
    assert!(
        capture["lines"]
            .as_array()
            .unwrap()
            .contains(&json!("processed:abc"))
    );
    assert!(
        capture["lines"]
            .as_array()
            .unwrap()
            .contains(&json!("ready"))
    );

    let detached = bridge
        .handle_json(
            &json!({"type":"subscription.release.request","requestId":"release",
        "subscriptionId":sub}),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        payload(&detached[0], "subscription.release.response")["subscriptionId"],
        sub
    );
    assert!(
        worker
            .client
            .list()
            .await
            .unwrap()
            .iter()
            .any(|t| t.id == id && t.exit_code.is_none())
    );
    drop(bridge);

    let mut resumed = TerminalBridge::new(worker.client.clone(), cat, false);
    let received = resumed.handle_json(&request, None).await.unwrap();
    let attached = payload(&received[0], "subscribe_terminal_response");
    let resumed_slot = attached["slot"].as_u64().unwrap() as u8;
    assert!(matches!(&received[1],Frame::Binary(data) if data.starts_with(&[5,resumed_slot])));
    assert!(
        matches!(&received[1],Frame::Binary(data) if String::from_utf8_lossy(data).contains("processed:abc"))
    );
    let wrong_slot = vec![2, resumed_slot.wrapping_add(1), b'x', b'\n'];
    resumed.handle_binary(&wrong_slot).await.unwrap();
    resumed
        .handle_json(
            &json!({"type":"terminal_input","terminalId":id,
        "message":{"type":"input","data":"def\n"}}),
            None,
        )
        .await
        .unwrap();
    output_contains(&mut resumed, resumed_slot, "processed:def").await;
    let dead = resumed
        .handle_json(
            &json!({"type":"kill_terminal_request","terminalId":id,"requestId":"kill"}),
            None,
        )
        .await
        .unwrap();
    assert_eq!(payload(&dead[0], "terminal_stream_exit")["terminalId"], id);
    assert_eq!(payload(&dead[1], "kill_terminal_response")["success"], true);
    assert!(worker.client.list().await.unwrap().is_empty());
    worker.stop().await;
}

#[tokio::test]
async fn live_attach_skips_replay_and_natural_exit_is_reported() {
    let worker = Worker::start().await;
    let mut bridge = TerminalBridge::new(worker.client.clone(), TerminalCatalog::default(), true);
    let create = json!({"type":"create_terminal_request","cwd":worker.root.path(),
        "command":"/bin/sh","args":["-c","read line; printf 'end-of-job\\n'"],"requestId":"create"});
    let created = bridge.handle_json(&create, None).await.unwrap();
    let id = payload(&created[0], "create_terminal_response")["terminal"]["id"]
        .as_str()
        .unwrap();
    let attached = bridge
        .handle_json(
            &json!({"type":"subscribe_terminal_request","terminalId":id,
        "requestId":"attach","restore":{"mode":"live"}}),
            None,
        )
        .await
        .unwrap();
    assert_eq!(attached.len(), 1);
    let slot = payload(&attached[0], "subscribe_terminal_response")["slot"]
        .as_u64()
        .unwrap() as u8;
    bridge.handle_binary(&[2, slot, b'\n']).await.unwrap();
    output_contains(&mut bridge, slot, "end-of-job").await;
    let exited = until(
        &mut bridge,
        |f| matches!(f,Frame::Json(v) if v["message"]["type"]=="terminal_stream_exit"),
    )
    .await;
    assert!(
        payload(&exited, "terminal_stream_exit")
            .get("error")
            .is_none()
    );
    let listed = bridge
        .handle_json(
            &json!({"type":"list_terminals_request","requestId":"list"}),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        payload(&listed[0], "list_terminals_response")["terminals"],
        json!([])
    );
    worker.client.close(id).await.unwrap();
    worker.stop().await;
}

#[tokio::test]
async fn terminal_inventory_tracks_activity_in_the_bound_workspace() {
    use pilsner_terminal::TerminalActivityState;

    let worker = Worker::start().await;
    let root = worker.root.path();
    let catalog = TerminalCatalog::default();
    let mut bridge = TerminalBridge::new(worker.client.clone(), catalog.clone(), true);
    let create = json!({
        "type": "create_terminal_request",
        "requestId": "create",
        "cwd": root,
        "workspaceId": "wks_primary",
        "command": "/bin/sh",
        "args": ["-c", "read line"],
    });
    let reply = bridge.handle_json(&create, Some(root)).await.unwrap();
    let id = payload(&reply[0], "create_terminal_response")["terminal"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let subscribe = |workspace: &str| json!({"type":"subscribe_terminals_request","workspaceId":workspace,"requestId":"observe"});
    let mut sibling = TerminalBridge::new(worker.client.clone(), catalog.clone(), true);
    let sibling_reply = sibling
        .handle_json(&subscribe("wks_sibling"), Some(root))
        .await
        .unwrap();
    assert_eq!(
        payload(&sibling_reply[0], "terminals_changed")["terminals"],
        json!([])
    );
    assert!(!sibling.watches_terminal(&id));

    let global = json!({"type":"subscribe_terminals_request","requestId":"global"});
    let mut unscoped = TerminalBridge::new(worker.client.clone(), catalog.clone(), true);
    let global_reply = unscoped.handle_json(&global, None).await.unwrap();
    assert_eq!(
        payload(&global_reply[0], "terminals_changed")["terminals"][0]["id"],
        id
    );
    assert!(!unscoped.watches_terminal(&id));

    let initial = bridge
        .handle_json(&subscribe("wks_primary"), Some(root))
        .await
        .unwrap();
    let initial = payload(&initial[0], "terminals_changed");
    let subscription = initial["subscriptionId"].as_str().unwrap();
    assert!(initial["terminals"][0]["activity"].is_null());
    assert!(bridge.watches_terminal(&id));
    let worker_info = worker.client.list().await.unwrap().pop().unwrap();
    assert_eq!(
        catalog.bound_workspace(&worker_info).as_deref(),
        Some("wks_primary")
    );

    async fn activity(bridge: &mut TerminalBridge, state: &str, reason: Option<&str>) {
        let frame = until(bridge, |frame| matches!(frame,Frame::Json(v)
            if v["message"]["type"] == "terminals_changed"
            && v["message"]["payload"]["terminals"][0]["activity"]["state"] == state
            && v["message"]["payload"]["terminals"][0]["activity"]["attentionReason"].as_str() == reason))
        .await;
        let terminal = &payload(&frame, "terminals_changed")["terminals"][0];
        assert_eq!(terminal["workspaceId"], "wks_primary");
        assert!(terminal["activity"]["changedAt"].is_number());
    }

    worker
        .client
        .set_activity(&id, TerminalActivityState::Working)
        .await
        .unwrap();
    activity(&mut bridge, "working", None).await;
    worker
        .client
        .set_activity(&id, TerminalActivityState::Idle)
        .await
        .unwrap();
    activity(&mut bridge, "idle", Some("finished")).await;
    assert!(worker.client.clear_finished_attention(&id).await.unwrap());
    activity(&mut bridge, "idle", None).await;
    worker
        .client
        .set_activity(&id, TerminalActivityState::Attention)
        .await
        .unwrap();
    activity(&mut bridge, "idle", Some("needs_input")).await;
    assert!(!worker.client.clear_finished_attention(&id).await.unwrap());
    assert!(
        timeout(Duration::from_millis(50), sibling.recv())
            .await
            .is_err()
    );

    let list =
        json!({"type":"list_terminals_request","workspaceId":"wks_primary","requestId":"list"});
    let listed = bridge.handle_json(&list, Some(root)).await.unwrap();
    assert_eq!(
        payload(&listed[0], "list_terminals_response")["terminals"][0]["activity"]["attentionReason"],
        "needs_input"
    );

    bridge.handle_json(&json!({"type":"subscription.release.request","subscriptionId":subscription,"requestId":"close"}),None).await.unwrap();
    assert!(!bridge.watches_terminal(&id));
    worker.client.close(&id).await.unwrap();
    worker.stop().await;
}
