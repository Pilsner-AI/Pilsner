use super::*;
use crate::{model::Event, store::Report};
use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
    response::IntoResponse,
};
use std::sync::{Arc, Mutex};

const BOOTSTRAP: &str = "synthetic-bootstrap-token";
const ISSUE: &str = "e41ace55-723f-4caa-a02b-3f3519b4e0c8";
const COMMENT: &str = "e41ace55-723f-4caa-a02b-3f3519b4e0c9";
const TRIGGER: &str = r#"
name: notify
on:
  github.issue_comment_created: { filters: { from_users: ['fixture'] } }
  slack.mention: { filters: { from_users: ['fixture'] } }
  linear.comment_created: { filters: { from_users: ['fixture'] } }
  discord.mention: { filters: { from_users: ['fixture'] } }
run:
  target: { workspace: fixture }
  agent: { provider: fixture }
  prompt: test
  reply: true
"#;

fn event(source: &str, connection: &str) -> Event {
    serde_json::from_value(json!({
        "source":source,"connection":connection,"actor":"fixture","body":"private inbound fixture"
    }))
    .unwrap()
}

fn store(path: &Path) -> Store {
    let store = Store::open(path, BOOTSTRAP).unwrap();
    store.create_org("demo", "Fixture").unwrap();
    store
        .save_trigger("demo", "notify", TRIGGER, Some(0))
        .unwrap();
    store
}

fn complete(store: &Store, run: &str) {
    let worker = store
        .enroll("demo", &format!("worker-{run}"), ["fixture".into()].into())
        .unwrap();
    let job = store
        .claim(&worker.id, &worker.token, now_ms())
        .unwrap()
        .unwrap();
    assert_eq!(job.run_id, run);
    let report = Report {
        lease_token: job.lease_token,
        status: "succeeded".into(),
        output: Some(json!({"text":"private output fixture"})),
        agent_id: None,
        session_available: false,
    };
    for _ in 0..2 {
        store
            .report(&worker.id, run, &worker.token, report.clone(), now_ms())
            .unwrap();
    }
}

fn admit(store: &Store, source: &str, connection: &str, target: ReplyTarget) -> String {
    let delivery = Uuid::new_v4().to_string();
    let receipt = store
        .ingest_signed_with_reply(
            "demo",
            &delivery,
            delivery.as_bytes(),
            event(source, connection),
            Some(target),
        )
        .unwrap();
    assert_eq!(receipt.run_ids.len(), 1);
    let run = receipt.run_ids[0].clone();
    complete(store, &run);
    run
}

fn reply_state(store: &Store, run: &str) -> Value {
    store
        .activity("demo", 25, 0, None)
        .unwrap()
        .runs
        .into_iter()
        .find(|r| r["run_id"] == run)
        .unwrap()
}

async fn trigger_output_journey(store: Store) {
    use crate::{
        http::{AppState, router},
        store::{ClaimFeatures, Fault},
    };
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    let org = "trigger-outputs";
    store.create_org(org, "Fixture").unwrap();
    let yaml = TRIGGER
        .replace(
            "  reply: true",
            "  outputs:\n    github.reply: {max: 1, required: true}",
        )
        .replace(
            "  github.issue_comment_created:",
            "  github.push: {filters: {from_users: ['fixture']}}\n  github.issue_comment_created:",
        );
    store.save_trigger(org, "notify", &yaml, Some(0)).unwrap();
    let worker = store
        .enroll(org, "runner", ["fixture".into()].into())
        .unwrap();
    let admit = |name: &str, source: &str, number: Option<u64>| {
        store
            .ingest_signed_with_reply(
                org,
                name,
                name.as_bytes(),
                event(source, "github"),
                number.map(|number| ReplyTarget::github("fixture/repo", number).unwrap()),
            )
            .unwrap()
            .run_ids
            .remove(0)
    };
    let push = admit("push", "github.push", None);
    let first = admit("first", "github.issue_comment_created", Some(42));
    let follow = admit("follow", "github.issue_comment_created", Some(42));
    let separate = admit("separate", "github.issue_comment_created", Some(43));
    assert_eq!(
        store.activity(org, 10, 0, Some("rejected")).unwrap().runs[0]["run_id"],
        push
    );
    assert!(
        store
            .claim(&worker.id, &worker.token, now_ms())
            .unwrap()
            .is_none()
    );
    let claim = || {
        store
            .claim_job(
                &worker.id,
                &worker.token,
                now_ms(),
                None,
                ClaimFeatures {
                    trigger_mcp: true,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap()
    };
    let first_job = claim();
    assert_eq!(first_job.run_id, first);
    let other_job = claim();
    assert_eq!(other_job.run_id, separate);
    let cap = first_job.trigger_mcp.as_ref().unwrap();
    let other = other_job.trigger_mcp.as_ref().unwrap();
    assert_ne!(cap.token, other.token);
    assert!(first_job.prompt.contains(&first));
    let app = router(AppState {
        store: store.clone(),
        integration: None,
    });
    let call = |path: String, token: String, id: u64, method: &str, params: Value| {
        let app = app.clone();
        let request = Request::post(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string(),
            ))
            .unwrap();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            (status, serde_json::from_slice::<Value>(&body).unwrap())
        }
    };
    let tool = |cap: &crate::store::ExecutionMcp, id, name: &str, arguments| {
        call(
            cap.path.clone(),
            cap.token.clone(),
            id,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        )
    };
    let auth_failure = call(
        cap.path.clone(),
        worker.token.clone(),
        1,
        "tools/list",
        json!({}),
    )
    .await;
    assert_eq!(auth_failure.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        call(
            cap.path.clone(),
            cap.token.clone(),
            1,
            "tools/list",
            json!({})
        )
        .await
        .1["result"]["tools"][1]["name"],
        "reply"
    );
    assert_eq!(
        tool(
            other,
            1,
            "reply",
            json!({"executionId":first,"content":"foreign"})
        )
        .await
        .1["result"]["isError"],
        true
    );
    let finish = json!({"executionId":first});
    assert_eq!(
        tool(cap, 2, "finish_execution", finish.clone()).await.1["result"]["isError"],
        true
    );
    let report = Report {
        lease_token: first_job.lease_token.clone(),
        status: "succeeded".into(),
        output: None,
        agent_id: Some("agt_11111111111111111111111111111111".into()),
        session_available: true,
    };
    assert!(matches!(
        store.report(&worker.id, &first, &worker.token, report.clone(), now_ms()),
        Err(Fault::Conflict(_))
    ));
    let mut running = report.clone();
    running.status = "running".into();
    running.session_available = false;
    store
        .report(&worker.id, &first, &worker.token, running, now_ms())
        .unwrap();
    let arguments = json!({"executionId":first,"content":"synthetic agent reply"});
    for _ in 0..2 {
        assert_eq!(
            tool(cap, 3, "reply", arguments.clone()).await.1["result"]["content"][0]["text"],
            "Reply queued; delivery is pending"
        );
    }
    assert_eq!(
        tool(
            cap,
            3,
            "reply",
            json!({"executionId":first,"content":"different"})
        )
        .await
        .1["result"]["isError"],
        true
    );
    assert_eq!(
        tool(cap, 4, "reply", arguments.clone()).await.1["result"]["content"][0]["text"],
        "Reply limit reached for this execution"
    );
    assert_eq!(
        tool(cap, 5, "finish_execution", finish.clone()).await.1["result"]["isError"],
        true
    );

    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    let endpoint = Router::new().fallback(move |uri: Uri, Json(body): Json<Value>| {
        capture.lock().unwrap().push((uri.path().to_owned(), body));
        async { StatusCode::CREATED }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, endpoint).await.unwrap() });
    let mut config = test_conn(Service::GitHub, "github", base);
    config.org = org.into();
    let sender = ReplyWorker::configure(vec![config], |_| Some("fixture-token".into()))
        .unwrap()
        .with_public_origin(Some("https://hub.example.invalid".into()));
    sender.tick(&store).await.unwrap();
    sender.tick(&store).await.unwrap();
    assert_eq!(
        tool(cap, 3, "reply", arguments.clone()).await.1["result"]["content"][0]["text"],
        "Reply delivered"
    );
    assert_eq!(
        tool(cap, 6, "finish_execution", finish).await.1["result"]["content"][0]["text"],
        "Execution finished"
    );
    store
        .report(&worker.id, &first, &worker.token, report, now_ms())
        .unwrap();
    let follow_job = claim();
    assert_eq!(follow_job.run_id, follow);
    assert_eq!(
        follow_job.agent_id.as_deref(),
        Some("agt_11111111111111111111111111111111")
    );
    store
        .report(
            &worker.id,
            &follow,
            &worker.token,
            Report {
                lease_token: follow_job.lease_token.clone(),
                status: "running".into(),
                output: None,
                agent_id: follow_job.agent_id.clone(),
                session_available: false,
            },
            now_ms(),
        )
        .unwrap();
    let follow_cap = follow_job.trigger_mcp.unwrap();
    assert_eq!(
        (follow_cap.path.as_str(), follow_cap.token.as_str()),
        (cap.path.as_str(), cap.token.as_str())
    );
    assert_eq!(
        tool(&follow_cap, 7, "reply", arguments).await.1["result"]["isError"],
        true
    );
    assert_eq!(
        tool(
            &follow_cap,
            3,
            "reply",
            json!({"executionId":follow,"content":"follow-up reply"})
        )
        .await
        .1["result"]["isError"],
        Value::Null
    );
    sender.tick(&store).await.unwrap();
    let alternate = yaml.replace(
        "github.reply: {max: 1, required: true}",
        "slack.reply: {max: 1}",
    );
    store
        .save_trigger(org, "notify", &alternate, Some(1))
        .unwrap();
    let native = admit("native", "github.issue_comment_created", Some(44));
    let native_job = claim();
    assert_eq!(native_job.run_id, native);
    let native_cap = native_job.trigger_mcp.as_ref().unwrap();
    for (id, content) in [(1, "native first"), (2, "native second")] {
        let args = json!({"executionId":native,"content":content});
        assert_eq!(
            tool(native_cap, id, "reply", args).await.1["result"]["isError"],
            Value::Null
        );
    }
    assert_eq!(
        tool(
            native_cap,
            3,
            "finish_execution",
            json!({"executionId":native})
        )
        .await
        .1["result"]["isError"],
        Value::Null
    );
    sender.tick(&store).await.unwrap();
    sender.tick(&store).await.unwrap();
    server.abort();
    let deliveries = seen.lock().unwrap();
    assert_eq!(deliveries.len(), 4);
    assert_eq!(
        deliveries[0],
        (
            "/repos/fixture/repo/issues/42/comments".into(),
            json!({"body":format!("synthetic agent reply\n\nOpen in Pilsner: https://hub.example.invalid/#org={org}&run={first}")})
        )
    );
    assert_eq!(
        deliveries[1],
        (
            "/repos/fixture/repo/issues/42/comments".into(),
            json!({"body":format!("follow-up reply\n\nOpen in Pilsner: https://hub.example.invalid/#org={org}&run={follow}")})
        )
    );
    let native = &deliveries[2..];
    assert!(
        native
            .iter()
            .all(|(path, _)| path == "/repos/fixture/repo/issues/44/comments")
    );
    assert!(
        native
            .iter()
            .any(|(_, body)| body["body"] == "native first")
    );
    assert!(
        native
            .iter()
            .any(|(_, body)| body["body"] == "native second")
    );
}

#[tokio::test]
async fn sqlite_trigger_reply_outputs() {
    let dir = tempfile::tempdir().unwrap();
    trigger_output_journey(Store::open(&dir.path().join("outputs.sqlite"), BOOTSTRAP).unwrap())
        .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_trigger_reply_outputs() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    trigger_output_journey(Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

fn implicit_replies(store: Store) {
    use crate::store::ClaimFeatures;
    store.create_org("demo", "Fixture").unwrap();
    store
        .save_trigger(
            "demo",
            "notify",
            &TRIGGER.replace("  reply: true\n", ""),
            Some(0),
        )
        .unwrap();
    let worker = store
        .enroll("demo", "connector", ["fixture".into()].into())
        .unwrap();
    let admit = |receipt: &str, target| {
        store
            .ingest_signed_with_reply(
                "demo",
                receipt,
                receipt.as_bytes(),
                event("github.issue_comment_created", "github"),
                Some(target),
            )
            .unwrap()
            .run_ids
            .remove(0)
    };
    let target = || ReplyTarget::github("fixture/repo", 7).unwrap();
    let legacy = admit("legacy", target());
    let job = store
        .claim(&worker.id, &worker.token, now_ms())
        .unwrap()
        .unwrap();
    assert_eq!(job.run_id, legacy);
    assert!(job.trigger_mcp.is_none());
    let report = |job: &crate::store::Job| Report {
        lease_token: job.lease_token.clone(),
        status: "succeeded".into(),
        output: None,
        agent_id: None,
        session_available: false,
    };
    store
        .report(&worker.id, &legacy, &worker.token, report(&job), now_ms())
        .unwrap();
    let claim = || {
        store
            .claim_job(
                &worker.id,
                &worker.token,
                now_ms(),
                None,
                ClaimFeatures {
                    trigger_mcp: true,
                    implicit_replies: true,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap()
    };
    let wrong = admit("mismatch", ReplyTarget::discord("123456789").unwrap());
    let wrong_job = claim();
    assert_eq!(wrong_job.run_id, wrong);
    assert!(wrong_job.trigger_mcp.is_none());
    store
        .report(
            &worker.id,
            &wrong,
            &worker.token,
            report(&wrong_job),
            now_ms(),
        )
        .unwrap();
    let run = admit("correct", target());
    let actual = claim();
    assert_eq!(actual.run_id, run);
    let offer = actual.trigger_mcp.as_ref().unwrap();
    let root = offer.path.split('/').nth(2).unwrap();
    assert!(
        store
            .queue_trigger_reply(root, &offer.token, &legacy, "foreign", "never", now_ms())
            .is_err()
    );
    assert!(
        store
            .queue_trigger_reply(
                root,
                &offer.token,
                &run,
                "correct",
                "actual reply",
                now_ms()
            )
            .is_ok()
    );
    assert!(
        store
            .claim_reply("demo", "other", Service::GitHub, now_ms())
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .claim_reply("demo", "github", Service::Discord, now_ms())
            .unwrap()
            .is_none()
    );
    let delivery = store
        .claim_reply("demo", "github", Service::GitHub, now_ms())
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(delivery.target).unwrap(),
        serde_json::to_value(target()).unwrap()
    );
    assert_eq!(delivery.body.as_deref(), Some("actual reply"));
    store
        .report(&worker.id, &run, &worker.token, report(&actual), now_ms())
        .unwrap();
    assert!(
        store
            .queue_trigger_reply(root, &offer.token, &run, "late", "never", now_ms())
            .is_err()
    );
}

#[test]
fn sqlite_implicit_trigger_replies_are_optional_and_scoped() {
    let dir = tempfile::tempdir().unwrap();
    implicit_replies(Store::open(&dir.path().join("implicit.sqlite"), BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_implicit_trigger_replies_are_optional_and_scoped() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    implicit_replies(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}

#[tokio::test]
async fn delivers_to_signed_affinity_only_and_recovers_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hub.sqlite");
    let first = store(&path);
    let github = admit(
        &first,
        "github.issue_comment_created",
        "github",
        ReplyTarget::github("fixture/repo", 42).unwrap(),
    );
    let slack = admit(
        &first,
        "slack.mention",
        "slack",
        ReplyTarget::slack("C001", "1234567890.123456").unwrap(),
    );
    let linear = admit(
        &first,
        "linear.comment_created",
        "linear",
        ReplyTarget::linear(ISSUE, Some(COMMENT)).unwrap(),
    );
    let discord = admit(
        &first,
        "discord.mention",
        "discord",
        ReplyTarget::discord("12345").unwrap(),
    );
    let forged = first
        .ingest("demo", None, "forged", event("slack.mention", "slack"))
        .unwrap()
        .run_ids
        .remove(0);
    complete(&first, &forged);
    drop(first);
    let reopened = Store::open(&path, BOOTSTRAP).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen.clone();
    let app = Router::new().fallback(
        move |uri: Uri, headers: HeaderMap, Json(body): Json<Value>| {
            let seen = seen_clone.clone();
            async move {
                seen.lock().unwrap().push((
                    uri.path().to_owned(),
                    headers["idempotency-key"].to_str().unwrap().to_owned(),
                    headers["authorization"].to_str().unwrap().to_owned(),
                    body,
                ));
                Json(json!({"ok":true,"data":{"commentCreate":{"success":true}}}))
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let worker = ReplyWorker::configure(
        vec![
            test_conn(Service::GitHub, "github", format!("{base}/gh")),
            test_conn(
                Service::Slack,
                "slack",
                format!("{base}/slack/chat.postMessage"),
            ),
            test_conn(Service::Linear, "linear", format!("{base}/graphql")),
            test_conn(Service::Discord, "discord", format!("{base}/discord")),
        ],
        |_| Some("fixture-token".into()),
    )
    .unwrap();
    worker.tick(&reopened).await.unwrap();
    worker.tick(&reopened).await.unwrap();
    server.abort();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert_eq!(seen[0].0, "/gh/repos/fixture/repo/issues/42/comments");
    assert_eq!(seen[0].2, "Bearer fixture-token");
    assert_eq!(seen[1].0, "/slack/chat.postMessage");
    assert_eq!(seen[1].3["channel"], "C001");
    assert_eq!(seen[1].3["thread_ts"], "1234567890.123456");
    assert_eq!(seen[2].0, "/graphql");
    assert_eq!(seen[2].2, "fixture-token");
    assert_eq!(seen[2].3["variables"]["input"]["issueId"], ISSUE);
    assert_eq!(seen[2].3["variables"]["input"]["parentId"], COMMENT);
    assert_eq!(seen[3].0, "/discord/channels/12345/messages");
    assert_eq!(seen[3].2, "Bot fixture-token");
    for ((_, key, _, body), run) in seen.iter().zip([github, slack, linear, discord]) {
        assert_eq!(key, &run);
        assert!(body.to_string().contains(&run));
        assert!(!body.to_string().contains("private"));
        assert_eq!(reply_state(&reopened, &run)["reply_state"], "sent");
    }
    assert!(reply_state(&reopened, &forged)["reply_state"].is_null());
}

fn test_conn(service: Service, connection: &str, endpoint: String) -> Connection {
    Connection {
        org: "demo".into(),
        connection: connection.into(),
        service,
        endpoint,
        token_env: "REPLY_TEST_TOKEN".into(),
    }
}

#[tokio::test]
async fn retries_definite_rejection_but_never_replays_an_ambiguous_send() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hub.sqlite");
    let store = store(&path);
    let run = admit(
        &store,
        "slack.mention",
        "slack",
        ReplyTarget::slack("C001", "1234567890.123456").unwrap(),
    );
    let keys = Arc::new(Mutex::new(Vec::new()));
    let copy = keys.clone();
    let app = Router::new().fallback(move |headers: HeaderMap| {
        let copy = copy.clone();
        async move {
            let mut keys = copy.lock().unwrap();
            keys.push(headers["idempotency-key"].to_str().unwrap().to_owned());
            if keys.len() == 1 {
                (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "0")]).into_response()
            } else {
                StatusCode::BAD_GATEWAY.into_response()
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = test_conn(
        Service::Slack,
        "slack",
        format!("http://{}/slack", listener.local_addr().unwrap()),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let worker = ReplyWorker::configure(vec![config], |_| Some("fixture-token".into())).unwrap();
    // SQLite commit latency must not consume the interval being tested.
    let base = now_ms();
    worker.tick_with_clock(&store, move || base).await.unwrap();
    assert_eq!(reply_state(&store, &run)["reply_state"], "ready");
    worker
        .tick_with_clock(&store, move || base + 1_999)
        .await
        .unwrap();
    assert_eq!(keys.lock().unwrap().len(), 1);
    worker
        .tick_with_clock(&store, move || base + 2_000)
        .await
        .unwrap();
    assert_eq!(reply_state(&store, &run)["reply_state"], "uncertain");
    worker
        .tick_with_clock(&store, move || base + CLAIM_MS)
        .await
        .unwrap();
    assert_eq!(*keys.lock().unwrap(), [run.clone(), run]);

    let recovery = admit(
        &store,
        "slack.mention",
        "slack",
        ReplyTarget::slack("C002", "1234567890.123456").unwrap(),
    );
    let job = store
        .claim_reply("demo", "slack", Service::Slack, now_ms())
        .unwrap()
        .unwrap();
    drop(store);
    let reopened = Store::open(&path, BOOTSTRAP).unwrap();
    reopened.tick(now_ms() + CLAIM_MS + 1).unwrap();
    reopened.finish_reply(&job, "sent", now_ms()).unwrap(); // A stale sender cannot modify a settled claim.
    worker.tick(&reopened).await.unwrap();
    assert_eq!(keys.lock().unwrap().len(), 2);
    assert_eq!(
        reply_state(&reopened, &recovery)["reply_state"],
        "uncertain"
    );
    server.abort();
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_reply_claim_is_durable_and_exclusive() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set isolated database URL");
    let first = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    let second = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    let org = format!("reply-{}", Uuid::new_v4().simple());
    first.create_org(&org, "Fixture").unwrap();
    first
        .save_trigger(&org, "notify", TRIGGER, Some(0))
        .unwrap();
    let receipt = first
        .ingest_signed_with_reply(
            &org,
            "signed",
            b"synthetic-signature",
            event("slack.mention", "slack"),
            ReplyTarget::slack("C001", "1234567890.123456"),
        )
        .unwrap();
    let worker = first
        .enroll(&org, "fixture", ["fixture".into()].into())
        .unwrap();
    let now = now_ms();
    let job = second
        .claim(&worker.id, &worker.token, now)
        .unwrap()
        .unwrap();
    let report = Report {
        lease_token: job.lease_token,
        status: "succeeded".into(),
        output: Some(json!({"text":"private output fixture"})),
        agent_id: None,
        session_available: false,
    };
    first
        .report(&worker.id, &job.run_id, &worker.token, report.clone(), now)
        .unwrap();
    second
        .report(&worker.id, &job.run_id, &worker.token, report, now)
        .unwrap();
    assert_eq!(receipt.run_ids, [job.run_id]);
    let (a, b) = std::thread::scope(|threads| {
        let a = threads.spawn(|| {
            first
                .claim_reply(&org, "slack", Service::Slack, now)
                .unwrap()
        });
        let b = threads.spawn(|| {
            second
                .claim_reply(&org, "slack", Service::Slack, now)
                .unwrap()
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_some(), b.is_some());
    let delivery = a.or(b).unwrap();
    second.finish_reply(&delivery, "sent", now).unwrap();
    assert!(
        first
            .claim_reply(&org, "slack", Service::Slack, now)
            .unwrap()
            .is_none()
    );
    let full = first.activity(&org, 1, 0, None).unwrap();
    assert_eq!(full.runs[0]["reply_state"], "sent");
    assert!(
        full.runs[0]["details"]
            .as_str()
            .unwrap()
            .contains("private output fixture")
    );
    let summary = second
        .activity_view(&org, 1, 0, Some("succeeded"), true)
        .unwrap();
    assert_eq!(summary.runs[0]["reply_state"], "sent");
    assert_eq!(summary.runs[0]["reply_attempts"], 1);
    assert!(summary.runs[0].get("details").is_none());
}

async fn trigger_chat_tool_grants(store: Store) {
    use crate::{
        http::{AppState, router},
        store::{ClaimFeatures, ExecutionMcp},
    };
    use axum::{
        Extension,
        body::{Body, to_bytes},
        extract::Request,
        http::Method,
    };
    use tower::ServiceExt;

    let org = "chat-tools";
    store.create_org(org, "Synthetic provider journey").unwrap();
    let yaml = r#"
name: notify
on:
  webhook.received: {}
run:
  target: { workspace: fixture }
  agent: { provider: fixture }
  continuation: { mode: key, key: digest }
  prompt: test
  tools:
    slack: { connection: engineering, actions: [post], channels: [C123] }
    discord: { connection: community, actions: [read, post], channels: ["123"] }
"#;
    for invalid in [
        yaml.replace("[post]", "[]"),
        yaml.replace("[post]", "[post, post]"),
        yaml.replace("[C123]", "[C123, C123]"),
        yaml.replace("[C123]", "[../test]"),
        yaml.replace("\"123\"", "123"),
        yaml.replace("connection: engineering", "connection: Invalid"),
    ] {
        assert!(
            store
                .save_trigger(org, "notify", &invalid, Some(0))
                .is_err()
        );
    }
    store.save_trigger(org, "notify", yaml, Some(0)).unwrap();
    let worker = store
        .enroll(org, "runner", ["fixture".into()].into())
        .unwrap();
    let admit = |name| {
        store
            .ingest(org, Some("notify"), name, event("webhook.received", "hook"))
            .unwrap()
            .run_ids
            .remove(0)
    };
    let claim = |trigger_mcp| {
        store
            .claim_job(
                &worker.id,
                &worker.token,
                now_ms(),
                None,
                ClaimFeatures {
                    trigger_mcp,
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let first = admit("first");
    assert!(claim(false).is_none());
    let job = claim(true).unwrap();
    assert_eq!(job.run_id, first);
    let cap = job.trigger_mcp.as_ref().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    let provider = Router::new().fallback(move |request: Request| {
        let capture = capture.clone();
        async move {
            let (parts, body) = request.into_parts();
            let path = parts.uri.path();
            let auth = parts.headers["authorization"].to_str().unwrap();
            let response = match (parts.method, path, auth) {
                (Method::GET, "/discord/channels/123", "Bot discord-fixture") =>
                    json!({"id":"123","guild_id":"42","type":0}),
                (Method::GET, "/discord/channels/124", "Bot discord-fixture") =>
                    json!({"id":"124","guild_id":"42","type":11,"parent_id":"123"}),
                (Method::GET, "/discord/channels/125", "Bot discord-fixture") =>
                    json!({"id":"125","guild_id":"42","type":11,"parent_id":"999"}),
                (Method::GET, "/discord/channels/124/messages", "Bot discord-fixture") =>
                    json!([{"id":"555","channel_id":"124","content":"allowed thread"}, {"id":"556","channel_id":"125","content":"private foreign message"}]),
                (Method::GET, "/discord/channels/124/messages/555", "Bot discord-fixture") =>
                    json!({"id":"555","channel_id":"124","content":"allowed thread"}),
                (Method::GET, "/discord/channels/123/messages", "Bot discord-fixture") =>
                    json!([{"id":"554","channel_id":"123","content":"base channel"}]),
                (Method::GET, "/discord/channels/123/messages/777", "Bot discord-fixture") =>
                    json!({"id":"777","channel_id":"123","content":"thread starter"}),
                (Method::GET, "/discord/guilds/42/threads/active", "Bot discord-fixture") =>
                    json!({"threads":[{"id":"124","type":11,"parent_id":"123"},{"id":"125","type":11,"parent_id":"999"}]}),
                (Method::POST, "/discord/channels/123/messages/777/threads", "Bot discord-fixture") => {
                    let parsed = serde_json::from_slice::<Value>(&to_bytes(body, 8192).await.unwrap()).unwrap();
                    assert_eq!(parsed["name"], "Follow-up");
                    json!({"id":"777","parent_id":"123","type":11})
                }
                (Method::POST, "/slack/chat.postMessage", "Bearer slack-fixture") |
                (Method::POST, "/discord/channels/124/messages", "Bot discord-fixture") |
                (Method::POST, "/discord/channels/777/messages", "Bot discord-fixture") => {
                    let parsed = serde_json::from_slice::<Value>(&to_bytes(body, 8192).await.unwrap()).unwrap();
                    let uncertain = parsed["text"] == "uncertain fixture";
                    let id = parts.headers["idempotency-key"].to_str().unwrap();
                    capture.lock().unwrap().push((path.to_owned(), id.to_owned(), parsed));
                    if uncertain { return StatusCode::INTERNAL_SERVER_ERROR.into_response(); }
                    json!({"ok":true})
                }
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            Json(response).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let mut slack = test_conn(
        Service::Slack,
        "engineering",
        format!("{base}/slack/chat.postMessage"),
    );
    let mut discord = test_conn(Service::Discord, "community", format!("{base}/discord"));
    slack.org = org.into();
    slack.token_env = "SLACK_FIXTURE".into();
    discord.org = org.into();
    discord.token_env = "DISCORD_FIXTURE".into();
    let outbound = Arc::new(
        ReplyWorker::configure(vec![slack, discord], |name| match name {
            "SLACK_FIXTURE" => Some("slack-fixture".into()),
            "DISCORD_FIXTURE" => Some("discord-fixture".into()),
            _ => None,
        })
        .unwrap(),
    );
    let app = router(AppState {
        store: store.clone(),
        integration: None,
    })
    .layer(Extension(outbound.clone()));
    let rpc = |cap: &ExecutionMcp, id, method: &str, params: Value| {
        let app = app.clone();
        let request = Request::post(&cap.path)
            .header("authorization", format!("Bearer {}", cap.token))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string(),
            ))
            .unwrap();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let body = to_bytes(response.into_body(), 16_384).await.unwrap();
            (status, serde_json::from_slice::<Value>(&body).unwrap())
        }
    };
    let tool = |cap: &ExecutionMcp, id, name: &str, args| {
        rpc(cap, id, "tools/call", json!({"name":name,"arguments":args}))
    };
    let list = rpc(cap, 0, "tools/list", json!({})).await.1;
    let names = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "finish_execution",
            "slack_post",
            "discord_list_channels",
            "discord_read",
            "discord_latest",
            "discord_post"
        ]
    );
    let channels = tool(
        cap,
        1,
        "discord_list_channels",
        json!({"executionId":first}),
    )
    .await
    .1;
    assert_eq!(
        channels["result"]["structuredContent"],
        json!({"connection":"community","channels":["123"]})
    );
    let arguments = json!({"executionId":first,"channel":"C123","content":"digest fixture"});
    for (name, args) in [
        ("slack_read", json!({"executionId":first,"channel":"C123"})),
        (
            "slack_post",
            json!({"executionId":first,"channel":"C999","content":"denied"}),
        ),
        (
            "slack_post",
            json!({"executionId":first,"channel":"C123","content":"denied","connection":"other"}),
        ),
        ("discord_read", json!({"executionId":first,"channel":"125"})),
        (
            "discord_post",
            json!({"executionId":first,"channel":"125","content":"denied"}),
        ),
        (
            "slack_post",
            json!({"executionId":Uuid::new_v4(),"channel":"C123","content":"denied"}),
        ),
        (
            "reply",
            json!({"executionId":first,"content":"no signed destination"}),
        ),
    ] {
        assert_eq!(
            tool(cap, 3, name, args).await.1["result"]["isError"],
            true,
            "{name}"
        );
    }
    let thread = tool(
        cap,
        4,
        "discord_read",
        json!({"executionId":first,"channel":"124"}),
    )
    .await
    .1;
    assert_eq!(
        thread["result"]["structuredContent"]["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        thread["result"]["structuredContent"]["messages"][0]["content"],
        "allowed thread"
    );
    let exact = tool(
        cap,
        5,
        "discord_read",
        json!({"executionId":first,
        "channel":"https://discord.com/channels/42/124/555"}),
    )
    .await
    .1;
    assert_eq!(
        exact["result"]["structuredContent"]["messages"][0]["id"],
        "555"
    );
    assert_eq!(
        tool(
            cap,
            5,
            "discord_read",
            json!({"executionId":first,
        "channel":"https://discord.com/channels/43/124/555"})
        )
        .await
        .1["result"]["isError"],
        true
    );
    let latest = tool(cap, 5, "discord_latest", json!({"executionId":first}))
        .await
        .1;
    assert_eq!(
        latest["result"]["structuredContent"]["messages"][0]["id"],
        "555"
    );
    assert_eq!(
        latest["result"]["structuredContent"]["messages"][1]["id"],
        "554"
    );
    assert!(!latest.to_string().contains("private foreign message"));
    let posted = tool(cap, 6, "slack_post", arguments.clone()).await.1;
    let pending = &posted["result"]["structuredContent"];
    assert_eq!(pending["state"], "ready");
    assert_eq!(
        tool(cap, 6, "slack_post", arguments.clone()).await.1["result"]["structuredContent"],
        *pending
    );
    let mut changed = arguments.clone();
    changed["content"] = json!("different");
    assert_eq!(
        tool(cap, 6, "slack_post", changed).await.1["result"]["isError"],
        true
    );
    let discord_args = json!({"executionId":first,"channel":"124","content":"thread fixture"});
    assert_eq!(
        tool(cap, 7, "discord_post", discord_args.clone()).await.1["result"]["structuredContent"]["state"],
        "ready"
    );
    outbound.tick(&store).await.unwrap();
    let delivered = tool(cap, 6, "slack_post", arguments).await.1;
    assert_eq!(delivered["result"]["structuredContent"]["state"], "sent");
    assert_eq!(
        delivered["result"]["structuredContent"]["receiptId"],
        pending["receiptId"]
    );
    assert_eq!(
        tool(cap, 7, "discord_post", discord_args).await.1["result"]["structuredContent"]["state"],
        "sent"
    );
    let contextual = json!({"executionId":first,"channel":"123","content":"context fixture",
        "thread":{"message":"777","name":"Follow-up"}});
    assert_eq!(
        tool(cap, 70, "discord_post", contextual.clone()).await.1["result"]["structuredContent"]["state"],
        "ready"
    );
    outbound.tick(&store).await.unwrap();
    assert_eq!(
        tool(cap, 70, "discord_post", contextual).await.1["result"]["structuredContent"]["state"],
        "sent"
    );
    let uncertain = json!({"executionId":first,"channel":"C123","content":"uncertain fixture"});
    tool(cap, 8, "slack_post", uncertain.clone()).await;
    outbound.tick(&store).await.unwrap();
    outbound.tick(&store).await.unwrap();
    assert_eq!(
        tool(cap, 8, "slack_post", uncertain).await.1["result"]["structuredContent"]["state"],
        "uncertain"
    );
    let crash = json!({"executionId":first,"channel":"C123","content":"crash fixture"});
    tool(cap, 9, "slack_post", crash.clone()).await;
    let clock = now_ms();
    let claimed = store
        .claim_chat_post(org, "engineering", Service::Slack, clock)
        .unwrap()
        .unwrap();
    assert!(
        store
            .claim_chat_post(org, "engineering", Service::Slack, clock + CLAIM_MS)
            .unwrap()
            .is_none()
    );
    store
        .finish_chat_post(&claimed, "sent", clock + CLAIM_MS + 1)
        .unwrap();
    assert_eq!(
        tool(cap, 9, "slack_post", crash).await.1["result"]["structuredContent"]["state"],
        "uncertain"
    );
    {
        let deliveries = seen.lock().unwrap();
        assert_eq!(deliveries.len(), 4);
        assert_eq!(deliveries[2].0, "/discord/channels/777/messages");
        assert_eq!(deliveries[0].1, pending["receiptId"]);
        assert_eq!(deliveries[0].2["channel"], "C123");
        assert_eq!(deliveries[1].0, "/discord/channels/124/messages");
        assert_eq!(deliveries[1].2["allowed_mentions"]["parse"], json!([]));
    }
    assert_eq!(
        tool(cap, 10, "finish_execution", json!({"executionId":first}))
            .await
            .1["result"]["isError"],
        Value::Null
    );
    assert_eq!(
        tool(
            cap,
            11,
            "slack_post",
            json!({"executionId":first,"channel":"C123","content":"late"})
        )
        .await
        .1["result"]["isError"],
        true
    );
    store
        .report(
            &worker.id,
            &first,
            &worker.token,
            Report {
                lease_token: job.lease_token,
                status: "succeeded".into(),
                output: None,
                agent_id: Some("agt_11111111111111111111111111111111".into()),
                session_available: true,
            },
            now_ms(),
        )
        .unwrap();
    assert_eq!(
        rpc(cap, 12, "tools/list", json!({})).await.0,
        StatusCode::CONFLICT
    );
    let changed_yaml = yaml.replace("C123", "C999");
    store
        .save_trigger(org, "notify", &changed_yaml, Some(1))
        .unwrap();
    let rejected = admit("changed");
    let activity = store.activity(org, 10, 0, Some("rejected")).unwrap();
    assert_eq!(activity.runs[0]["run_id"], rejected);
    assert!(
        activity.runs[0]["details"]
            .as_str()
            .unwrap()
            .contains("run.tools changed")
    );
    assert!(claim(true).is_none());
    let new_key = changed_yaml.replace("key: digest", "key: second");
    store
        .save_trigger(org, "notify", &new_key, Some(2))
        .unwrap();
    let second = admit("new-key");
    let next = claim(true).unwrap();
    assert_eq!(next.run_id, second);
    assert_ne!(next.trigger_mcp.unwrap().token, cap.token);
    server.abort();
}

#[tokio::test]
async fn sqlite_trigger_chat_tool_grants() {
    let dir = tempfile::tempdir().unwrap();
    trigger_chat_tool_grants(Store::open(&dir.path().join("tools.sqlite"), BOOTSTRAP).unwrap())
        .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_trigger_chat_tool_grants() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    trigger_chat_tool_grants(Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}
