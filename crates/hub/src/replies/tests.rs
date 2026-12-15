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
