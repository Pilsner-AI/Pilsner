use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use hmac::{Hmac, Mac};
use pilsner_hub::{
    http::{AppState, GitHubIngress, router},
    store::{Store, now_ms},
};
use serde_json::{Value, json};
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-events-bootstrap-token";
const SIGNING: &[u8] = b"synthetic-events-signing-key";
const TRIGGER: &str = r#"name: route
on:
  github.issue_created:
    connection: fixture
    filters:
      repo: example/right
      from_users: [private-sender]
run:
  target: { workspace: fixture }
  agent: { provider: fixture }
  reply: true
  prompt: "${{ pilsner.prompt }}"
"#;

fn server(store: Store, org: &str) -> Router {
    router(AppState {
        store,
        integration: Some(GitHubIngress {
            org: org.into(),
            connection: "fixture".into(),
            secret: SIGNING.into(),
        }),
    })
}

async fn request(router: &Router, method: Method, path: &str, token: &str) -> (StatusCode, Value) {
    response(
        router,
        Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

async fn response(router: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 128 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn signed_event(router: &Router) -> (StatusCode, Value) {
    let payload = json!({"action":"opened","sender":{"login":"private-sender"},
        "repository":{"full_name":"example/wrong"},
        "issue":{"title":"private-event-title","number":10,"body":"private-event-body"}})
    .to_string();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(SIGNING).unwrap();
    mac.update(payload.as_bytes());
    let signature = format!("sha256={:x}", mac.finalize().into_bytes());
    response(
        router,
        Request::post("/integrations/github/events")
            .header("x-github-event", "issues")
            .header("x-github-delivery", "fixture-delivery")
            .header("x-hub-signature-256", signature)
            .body(Body::from(payload))
            .unwrap(),
    )
    .await
}

async fn replay_journey(open: impl Fn() -> Store, upgrade: impl FnOnce()) {
    let org = format!("event-{}", uuid::Uuid::new_v4().simple());
    let other = format!("other-{}", uuid::Uuid::new_v4().simple());
    let first = open();
    first.create_org(&org, "Events fixture").unwrap();
    first.create_org(&other, "Other org").unwrap();
    let reviewer = first.issue_key(&org, vec!["activity".into()]).unwrap();
    let dispatcher = first.issue_key(&org, vec!["dispatch".into()]).unwrap();
    let operator = first
        .issue_key(&org, vec!["activity".into(), "dispatch".into()])
        .unwrap();
    let outsider = first
        .issue_key(&other, vec!["activity".into(), "dispatch".into()])
        .unwrap();
    first.save_trigger(&org, "route", TRIGGER, Some(0)).unwrap();

    let intake = server(first.clone(), &org);
    let (status, original) = signed_event(&intake).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(original["disposition"], "trigger_filters_rejected");
    assert_eq!(original["run_ids"], json!([]));
    let receipt = original["receipt_id"].as_str().unwrap();
    let activity = format!("/v1/organizations/{org}/activity");
    let path = format!("{activity}/unmatched/{receipt}");
    let replay = format!("{path}/replay");
    drop(intake);
    drop(first);

    upgrade();
    let first = open();
    let second = open();
    let a = server(first.clone(), &org);
    let b = server(second.clone(), &org);
    let (status, detail) = request(&a, Method::GET, &path, &reviewer.token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["reason"], "trigger_filters_rejected");
    assert_eq!(detail["connection"], "fixture");
    assert_eq!(detail["can_replay"], false);
    assert!(!detail.to_string().contains("private-"));
    assert_eq!(
        request(&b, Method::POST, &replay, &reviewer.token).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&b, Method::POST, &replay, &dispatcher.token)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let foreign = format!("/v1/organizations/{other}/activity/unmatched/{receipt}");
    assert_eq!(
        request(&b, Method::GET, &foreign, &outsider.token).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(
            &b,
            Method::POST,
            &format!("{foreign}/replay"),
            &outsider.token
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&a, Method::POST, &replay, &operator.token).await.0,
        StatusCode::CONFLICT
    );
    let (_, list) = request(&a, Method::GET, &activity, &reviewer.token).await;
    assert_eq!(list["unmatched"].as_array().unwrap().len(), 1);
    assert_eq!(list["runs"], json!([]));
    assert!(!list.to_string().contains("private-"));

    first
        .save_trigger(
            &org,
            "route",
            &TRIGGER.replace("example/right", "example/wrong"),
            Some(1),
        )
        .unwrap();
    let (one, two) = tokio::join!(
        request(&a, Method::POST, &replay, &operator.token),
        request(&b, Method::POST, &replay, &operator.token)
    );
    assert!(
        matches!(
            (one.0, two.0),
            (StatusCode::ACCEPTED, StatusCode::OK) | (StatusCode::OK, StatusCode::ACCEPTED)
        ),
        "{one:?}; {two:?}",
    );
    assert_eq!(one.1["receipt_id"], two.1["receipt_id"]);
    assert_eq!(one.1["run_ids"], two.1["run_ids"]);
    assert_ne!(one.1["receipt_id"], receipt);
    assert_eq!(one.1["run_ids"].as_array().unwrap().len(), 1);
    let (_, original_again) = signed_event(&a).await;
    assert_eq!(original_again["receipt_id"], receipt);
    assert_eq!(original_again["run_ids"], json!([]));
    let worker = first
        .enroll(&org, "worker", ["fixture".to_string()].into())
        .unwrap();
    let job = second
        .claim(&worker.id, &worker.token, now_ms())
        .unwrap()
        .unwrap();
    assert!(job.prompt.contains("private-event-body"));
    drop(a);
    drop(b);
    drop(first);
    drop(second);

    let restarted = server(open(), &org);
    let (_, list) = request(&restarted, Method::GET, &activity, &reviewer.token).await;
    assert_eq!(
        list["unmatched"][0]["replay_receipt_id"],
        one.1["receipt_id"]
    );
    for (view, filter, stamp, id) in [
        ("runs", "trigger=route", "created_ms", "run_id"),
        (
            "unmatched",
            "reason=trigger_filters_rejected",
            "received_ms",
            "receipt_id",
        ),
    ] {
        let url = format!("{activity}?view={view}&provider=github&range=24h&{filter}&limit=1");
        let (status, page) = request(&restarted, Method::GET, &url, &reviewer.token).await;
        assert_eq!(status, StatusCode::OK);
        let row = &page[view][0];
        assert_eq!(row[id], list[view][0][id]);
        assert!(row.get("details").is_none());
        assert!(!page.to_string().contains("private-"));
        let cursor = format!("{}:{}", row[stamp], row[id].as_str().unwrap());
        let next = format!("{url}&cursor={cursor}");
        let (status, tail) = request(&restarted, Method::GET, &next, &reviewer.token).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(tail[view], json!([]));
    }
    assert_eq!(list["runs"][0]["run_id"], one.1["run_ids"][0]);
    assert_eq!(list["runs"][0]["revision"], 2);
    assert!(list["runs"][0]["reply_state"].is_null());
    let page = format!("{activity}?view=runs&q=FIXTURE&daemon={}", worker.id);
    let (status, matched) = request(&restarted, Method::GET, &page, &reviewer.token).await;
    assert_eq!(status, StatusCode::OK, "{matched}");
    assert_eq!(matched["runs"][0]["run_id"], job.run_id);
    assert_eq!(matched["runs"][0]["worker"], "worker");
    assert!(matched["runs"][0].get("details").is_none());
    let ranked = format!("{activity}?view=runs&sort=status&dir=asc");
    let (status, matched) = request(&restarted, Method::GET, &ranked, &reviewer.token).await;
    assert_eq!(status, StatusCode::OK, "{matched}");
    assert_eq!(matched["runs"][0]["run_id"], job.run_id);
    assert!(matched["runs"][0].get("cursor_rank").is_none());
    let stamp = matched["runs"][0]["created_ms"].as_i64().unwrap();
    let tail = format!("{ranked}&cursor=sa:6:{stamp}:{}", job.run_id);
    let (status, remaining) = request(&restarted, Method::GET, &tail, &reviewer.token).await;
    assert_eq!(status, StatusCode::OK, "{remaining}");
    assert_eq!(remaining["runs"], json!([]));
    let private = format!("{activity}?view=unmatched&q=private-event-body");
    let (status, absent) = request(&restarted, Method::GET, &private, &reviewer.token).await;
    assert_eq!(status, StatusCode::OK, "{absent}");
    assert_eq!(absent["unmatched"], json!([]));
    let (_, again) = request(&restarted, Method::POST, &replay, &operator.token).await;
    assert_eq!(again["receipt_id"], one.1["receipt_id"]);
    assert_eq!(again["duplicate"], true);
}

#[tokio::test]
async fn sqlite_review_and_replay_is_scoped_private_and_durable() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("events.sqlite");
    replay_journey(
        || Store::open(&path, BOOTSTRAP).unwrap(),
        || {
            // Recreate the exact v4 layout with its original receipt left intact.
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch("DROP TABLE event_replays; PRAGMA user_version=4")
                .unwrap();
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_review_and_replay_is_scoped_private_and_durable() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    replay_journey(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap(), || {}).await;
}
