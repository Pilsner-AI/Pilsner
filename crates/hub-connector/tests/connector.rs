#![cfg(unix)]

use axum::{
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
};
use pilsner_hub::{
    http::{AppState, router},
    model::Event,
    store::{Store, now_ms},
};
use rusqlite::Connection;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};
use tokio::{net::TcpListener, process::Command};

const WS: &str = "wsp_11111111111111111111111111111111";
const TRIGGER: &str = "
name: check
on:
  manual.run: {}
run:
  target:
    workspace: wsp_11111111111111111111111111111111
  agent:
    provider: fixture
  prompt: test
  max_runtime: 10m
  continuation: same_revision
";

async fn connector(root: &Path, hub: &str, id: &str, token: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_pilsner-hub-connector"))
        .arg("--once")
        .arg("--hub")
        .arg(hub)
        .arg("--worker")
        .arg(id)
        .arg("--state")
        .arg(root.join("state"))
        .arg("--pilsner-home")
        .arg(root)
        .arg("--pilsner")
        .arg(root.join("pilsner"))
        .arg("--allow-workspace")
        .arg(WS)
        .arg("--allow-provider")
        .arg("fixture")
        .env("PILSNER_HUB_WORKER_TOKEN", token)
        .env("PILSNER_HOST", "should-not-be-inherited")
        .output()
        .await
        .unwrap()
}

fn install_fixture(root: &Path) {
    let cli = root.join("pilsner");
    fs::write(&cli, include_str!("fake-pilsner.py")).unwrap();
    fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
}

fn enqueue(store: &Store, key: &str) -> String {
    let event = Event::manual(None, "fixture".into(), Default::default());
    store
        .ingest("demo", Some("check"), key, event)
        .unwrap()
        .run_ids
        .remove(0)
}

#[tokio::test]
async fn resumes_only_on_original_worker_and_does_not_count_older_turn() {
    let root = tempfile::tempdir().unwrap();
    install_fixture(root.path());
    let db = root.path().join("hub.db");
    let store = Store::open(&db, "synthetic-bootstrap-token-long").unwrap();
    store.create_org("demo", "Demo").unwrap();
    store
        .save_trigger("demo", "check", TRIGGER, Some(0))
        .unwrap();
    let workers = ["fixture-a", "fixture-b"]
        .map(|name| store.enroll("demo", name, [WS.into()].into()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let lost_ack = Arc::new(AtomicBool::new(false));
    let drop_once = lost_ack.clone();
    let response_loss = middleware::from_fn(move |request: Request, next: Next| {
        let drop_once = drop_once.clone();
        async move {
            let report = request.uri().path().contains("/runs/");
            let mut response = next.run(request).await;
            if report && response.status().is_success() && !drop_once.swap(true, Ordering::SeqCst) {
                // The report has committed, but the gateway lost its reply.
                *response.status_mut() = StatusCode::BAD_GATEWAY;
            }
            response
        }
    });
    let server = tokio::spawn(
        axum::serve(
            listener,
            router(AppState {
                store: store.clone(),
                integration: None,
            })
            .layer(response_loss),
        )
        .into_future(),
    );

    let first = enqueue(&store, "one");
    let followup = enqueue(&store, "two");
    let act = |id: &str| {
        store
            .activity("demo", 10, 0, None)
            .unwrap()
            .runs
            .into_iter()
            .find(|run| run["run_id"] == id)
            .unwrap()
    };
    let out = connector(root.path(), &url, &workers[0].id, &workers[0].token).await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(act(&first)["status"], "succeeded");
    assert!(lost_ack.load(Ordering::SeqCst));
    assert_eq!(act(&first)["attempts"], 1);
    assert!(
        store
            .claim(&workers[1].id, &workers[1].token, now_ms())
            .unwrap()
            .is_none()
    );

    // The daemon accepts the continuation but the connection drops before the connector
    // receives the receipt. Expire the lease without waiting for wall-clock time.
    let out = connector(root.path(), &url, &workers[0].id, &workers[0].token).await;
    assert!(!out.status.success());
    assert_eq!(act(&followup)["status"], "running");
    Connection::open(&db)
        .unwrap()
        .execute("UPDATE runs SET lease_until_ms=0 WHERE id=?1", [&followup])
        .unwrap();
    let out = connector(root.path(), &url, &workers[0].id, &workers[0].token).await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(act(&followup)["status"], "failed");
    assert_eq!(act(&followup)["attempts"], 2);
    assert_eq!(
        fs::read_to_string(root.path().join("send-receipt")).unwrap(),
        followup
    );

    let third = enqueue(&store, "three");
    fs::write(root.path().join("archived"), "").unwrap();
    let out = connector(root.path(), &url, &workers[0].id, &workers[0].token).await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(act(&third)["status"], "interrupted");
    assert_eq!(
        fs::read_to_string(root.path().join("create-receipt")).unwrap(),
        first
    );
    server.abort();
}
