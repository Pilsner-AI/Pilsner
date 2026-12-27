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

#[tokio::test]
async fn project_claim_checks_exact_workspace_directory_again_after_retry() {
    use axum::{Json, Router, routing::post};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    let root = tempfile::tempdir().unwrap();
    install_fixture(root.path());
    let workspace = root.path().to_str().unwrap();
    let run = uuid::Uuid::new_v4();
    let worker = uuid::Uuid::new_v4().to_string();
    let claims = Arc::new(Mutex::new(Vec::new()));
    let jobs = claims.clone();
    let reports = Arc::new(Mutex::new(Vec::<Value>::new()));
    let outcomes = reports.clone();
    let claim_job = json!({"job":{
        "run_id":run,"lease_token":"fixture-lease", "workspace":WS,
        "expected_cwd":workspace, "agent":{"provider":"fixture"},
        "agent_id":format!("agt_{}", "2".repeat(32)),
        "prompt":"test", "deadline_ms":now_ms()+60_000,
    }});
    let routes = Router::new()
        .route(
            "/v1/workers/{id}/claim",
            post(move |req: Request| {
                let jobs = jobs.clone();
                let claim_job = claim_job.clone();
                async move {
                    jobs.lock()
                        .unwrap()
                        .push(req.headers().get("x-pilsner-project-binding").cloned());
                    Json(claim_job)
                }
            }),
        )
        .route(
            "/v1/workers/{id}/runs/{run}",
            post(move |Json(report): Json<Value>| {
                let outcomes = outcomes.clone();
                async move {
                    outcomes.lock().unwrap().push(report);
                    StatusCode::NO_CONTENT
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(axum::serve(listener, routes).into_future());
    let poll = || connector(root.path(), &url, &worker, "synthetic-worker-token-long");

    let override_cwd = root.path().join("workspace-cwd");
    // A trailing component differs even when it refers to the same directory.
    fs::write(&override_cwd, format!("{workspace}/.")).unwrap();
    assert!(poll().await.status.success());
    assert!(!root.path().join("send-receipt").exists());
    assert!(
        !root
            .path()
            .join("state")
            .join(format!("{run}.json"))
            .exists()
    );
    assert_eq!(reports.lock().unwrap().len(), 1);

    // The synthetic daemon accepts the send and then loses the acknowledgment.
    fs::remove_file(&override_cwd).unwrap();
    assert!(!poll().await.status.success());
    assert!(root.path().join("send-receipt").exists());

    // The connector must recheck on a reclaimed job with a saved journal. If it
    // instead resends, the fixture returns the receipt and reports that turn failed.
    fs::write(&override_cwd, "/private/unrelated-workspace").unwrap();
    let out = poll().await;
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    let reports = reports.lock().unwrap();
    assert_eq!(
        reports
            .iter()
            .map(|r| r["status"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["interrupted", "running", "interrupted"]
    );
    for refusal in [&reports[0], &reports[2]] {
        assert_eq!(
            refusal["output"],
            json!({
                "reason":"local workspace directory does not match the authorized binding"
            })
        );
        assert!(refusal["agent_id"].is_null());
    }
    let claims = claims.lock().unwrap();
    assert_eq!(claims.len(), 3);
    assert!(
        claims
            .iter()
            .all(|header| header.as_ref().is_some_and(|header| header == "1"))
    );
    server.abort();
}

#[tokio::test]
async fn declared_step_outputs_are_bound_to_the_completed_initial_turn() {
    use axum::{Json, Router, routing::post};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    let schema = json!({"type":"object","properties":{"selected":{"type":"string"}},
                        "required":["selected"],"additionalProperties":false});
    for (fragments, schema, continuation, lose_create, status, expected) in [
        (
            vec!["{\"selected\":".into(), "\"initial\"}".into()],
            Some(schema.clone()),
            false,
            true,
            "succeeded",
            json!({"selected":"initial"}),
        ),
        (
            vec![],
            Some(schema.clone()),
            false,
            false,
            "failed",
            Value::Null,
        ),
        (
            vec!["private prose {\"selected\":\"do not leak\"}".into()],
            Some(schema.clone()),
            false,
            false,
            "failed",
            Value::Null,
        ),
        (
            vec!["[\"private array\"]".into()],
            Some(schema.clone()),
            false,
            false,
            "failed",
            Value::Null,
        ),
        (
            vec![format!("{{\"selected\":\"{}\"}}", "x".repeat(64 * 1024))],
            Some(schema.clone()),
            false,
            false,
            "failed",
            Value::Null,
        ),
        (
            vec!["{\"selected\":\"legacy\"}".into()],
            None,
            false,
            false,
            "succeeded",
            Value::Null,
        ),
        (
            vec![],
            Some(schema.clone()),
            true,
            false,
            "interrupted",
            Value::Null,
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        install_fixture(root.path());
        let run = uuid::Uuid::new_v4();
        let agent = format!("agt_{}", "2".repeat(32));
        let worker = uuid::Uuid::new_v4().to_string();
        let mut events = vec![json!(["user_message", {"text":"test"}])];
        for fragment in fragments {
            events.push(json!(["text_delta", {"text":fragment}]));
        }
        events.extend([
            json!(["completed", {}]),
            json!(["user_message", {"text":"unrelated turn"}]),
            json!(["text_delta", {"text":"{\"selected\":\"private later response\"}"}]),
            json!(["completed", {}]),
        ]);
        fs::write(
            root.path().join("step-output.json"),
            json!({"events":events,"schema":schema,"loseCreate":lose_create}).to_string(),
        )
        .unwrap();
        let reports = Arc::new(Mutex::new(Vec::<Value>::new()));
        let outcomes = reports.clone();
        let job = json!({"job":{
            "run_id":run,"lease_token":"fixture-lease","workspace":WS,
            "agent":{"provider":"fixture"},"agent_id":continuation.then_some(&agent),
            "output_schema":schema,"prompt":"test","deadline_ms":now_ms()+60_000,
        }});
        let app = Router::new()
            .route(
                "/v1/workers/{id}/claim",
                post(move |req: Request| {
                    let job = job.clone();
                    async move {
                        assert_eq!(req.headers()["x-pilsner-step-output"], "1");
                        Json(job)
                    }
                }),
            )
            .route(
                "/v1/workers/{id}/runs/{run}",
                post(move |Json(report): Json<Value>| {
                    let outcomes = outcomes.clone();
                    async move {
                        outcomes.lock().unwrap().push(report);
                        StatusCode::NO_CONTENT
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(axum::serve(listener, app).into_future());
        let poll = || connector(root.path(), &url, &worker, "synthetic-worker-token-long");

        if lose_create {
            // Recover an accepted local create with a lost acknowledgement.
            assert!(!poll().await.status.success());
            assert_eq!(
                fs::read_to_string(root.path().join("create-receipt")).unwrap(),
                run.to_string()
            );
        }
        let out = poll().await;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        {
            let reports = reports.lock().unwrap();
            let finals = reports
                .iter()
                .filter(|r| r["status"] != "running")
                .collect::<Vec<_>>();
            assert_eq!(finals.len(), 1);
            assert_eq!(finals[0]["status"], status);
            assert_eq!(finals[0]["output"], expected);
            assert!(
                reports
                    .iter()
                    .filter(|r| r["status"] == "running")
                    .all(|r| r["output"].is_null())
            );
        }
        if continuation {
            assert!(!root.path().join("create-receipt").exists());
            assert!(!root.path().join("send-receipt").exists());
        } else {
            let saved: Value = serde_json::from_str(
                &fs::read_to_string(root.path().join("state").join(format!("{run}.json"))).unwrap(),
            )
            .unwrap();
            assert_eq!(saved["output_schema"], json!(schema));
            assert_eq!(saved["agent_id"], agent);
        }
        server.abort();
    }
}

#[tokio::test]
async fn declared_worker_launch_contract_is_published_and_enforced_before_launch() {
    use axum::body::{Body, to_bytes};
    use serde_json::{Value, json};
    let root = tempfile::tempdir().unwrap();
    install_fixture(root.path());
    let db = root.path().join("hub.db");
    let store = Store::open(&db, "synthetic-launch-contract-bootstrap").unwrap();
    store.create_org("demo", "Demo").unwrap();
    let trigger = TRIGGER.replace(
        "provider: fixture",
        "provider: fixture\n    model: not-allowed",
    );
    store
        .save_trigger("demo", "check", &trigger, Some(0))
        .unwrap();
    let run = enqueue(&store, "refused-model");
    let worker = store.enroll("demo", "fixture", [WS.into()].into()).unwrap();
    let contract = root.path().join("contract.json");
    fs::write(
        &contract,
        json!({(WS):[{"provider":"fixture","model":"approved"}]}).to_string(),
    )
    .unwrap();
    let submitted = Arc::new(AtomicBool::new(false));
    let viewed = submitted.clone();
    let app = router(AppState {
        store: store.clone(),
        integration: None,
    })
    .layer(middleware::from_fn(move |req: Request, next: Next| {
        let viewed = viewed.clone();
        async move {
            if !req.uri().path().ends_with("/launch-contract") {
                return next.run(req).await;
            }
            let (parts, body) = req.into_parts();
            let body = to_bytes(body, 65_536).await.unwrap();
            let body_json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body_json[0]["workspace"], WS);
            assert_eq!(body_json[0]["agents"][0]["model"], "approved");
            viewed.store(true, Ordering::Relaxed);
            next.run(Request::from_parts(parts, Body::from(body))).await
        }
    }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(axum::serve(socket, app).into_future());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        Command::new(env!("CARGO_BIN_EXE_pilsner-hub-connector"))
            .args(["--once", "--hub", &url, "--worker", &worker.id, "--state"])
            .arg(root.path().join("state"))
            .arg("--pilsner-home")
            .arg(root.path())
            .arg("--pilsner")
            .arg(root.path().join("pilsner"))
            .args([
                "--allow-workspace",
                WS,
                "--allow-provider",
                "fixture",
                "--launch-contract",
            ])
            .arg(contract)
            .env("PILSNER_HUB_WORKER_TOKEN", &worker.token)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(result.status.success());
    assert!(submitted.load(Ordering::Relaxed));
    assert!(!root.path().join("create-receipt").exists());
    let activity = store.activity("demo", 10, 0, None).unwrap();
    assert_eq!(activity.runs[0]["run_id"], run);
    assert_eq!(activity.runs[0]["status"], "interrupted");
    server.abort();
}

#[tokio::test]
async fn connector_launches_scoped_chat_tools_for_manual_trigger() {
    use axum::{Extension, Json, Router, http::HeaderMap};
    use pilsner_hub::replies::ReplyWorker;
    use serde_json::{Value, json};
    use std::sync::Mutex;

    let root = tempfile::tempdir().unwrap();
    install_fixture(root.path());
    let db = root.path().join("hub.db");
    let store = Store::open(&db, "synthetic-bootstrap-token-long").unwrap();
    store.create_org("demo", "Demo").unwrap();
    let yaml = format!(
        "{TRIGGER}  tools:\n    slack: {{connection: fixture, actions: [post], channels: [C123]}}\n"
    );
    store.save_trigger("demo", "check", &yaml, Some(0)).unwrap();
    let worker = store.enroll("demo", "fixture", [WS.into()].into()).unwrap();
    let run = enqueue(&store, "chat-tools");
    fs::write(root.path().join("trigger-chat-tool"), &run).unwrap();

    let workspace_token = "synthetic-provider-token";
    let deliveries = Arc::new(Mutex::new(Vec::new()));
    let seen = deliveries.clone();
    let provider = Router::new().route(
        "/api/chat.postMessage",
        axum::routing::post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let authorization = format!("Bearer {workspace_token}");
            assert_eq!(headers["authorization"], authorization);
            seen.lock().unwrap().push(body);
            async { Json(json!({"ok":true})) }
        }),
    );
    let provider_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/api/chat.postMessage",
        provider_listener.local_addr().unwrap()
    );
    let provider_task = tokio::spawn(axum::serve(provider_listener, provider).into_future());
    let config = root.path().join("outbound.json");
    fs::write(
        &config,
        json!([{
            "org":"demo","connection":"fixture","service":"slack","endpoint":endpoint,
            "token_env":"SYNTHETIC_PROVIDER_TOKEN",
        }])
        .to_string(),
    )
    .unwrap();
    let outbound = Arc::new(
        ReplyWorker::open_with_token_source(&config, |name| {
            (name == "SYNTHETIC_PROVIDER_TOKEN").then(|| workspace_token.to_owned())
        })
        .unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(
        axum::serve(
            listener,
            router(AppState {
                store: store.clone(),
                integration: None,
            })
            .layer(Extension(outbound.clone())),
        )
        .into_future(),
    );
    let out = connector(root.path(), &url, &worker.id, &worker.token).await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let activity = store.activity("demo", 10, 0, None).unwrap();
    assert_eq!(activity.runs[0]["run_id"], run);
    assert_eq!(activity.runs[0]["status"], "succeeded");
    // The post is durable even if the connector exits before the worker sends it.
    outbound.tick(&store).await.unwrap();
    outbound.tick(&store).await.unwrap();
    let delivered = deliveries.lock().unwrap();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["channel"], "C123");
    assert_eq!(delivered[0]["text"], "synthetic connector report");
    provider_task.abort();
    server.abort();
}
