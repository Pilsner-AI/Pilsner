use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use hmac::{Hmac, KeyInit, Mac};
use pilsner_hub::{
    http::{AppState, GitHubIngress, router},
    model::Event,
    store::{Report, Store, now_ms},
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
    let signature = format!(
        "sha256={}",
        base16ct::lower::encode_string(&mac.finalize().into_bytes())
    );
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
    let run_path = format!("{activity}/runs/{}", job.run_id);
    let (status, run) = request(&restarted, Method::GET, &run_path, &reviewer.token).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    let mut metadata = run.as_object().unwrap().clone();
    let duration = metadata.remove("duration_ms").unwrap().as_i64().unwrap();
    assert!(duration >= 0 && duration <= now_ms() - run["created_ms"].as_i64().unwrap());
    assert_eq!(
        Value::Object(metadata),
        json!({
            "run_id": job.run_id, "trigger": "route", "revision": 2, "workspace": "fixture",
            "status": "leased", "source": list["runs"][0]["source"],
            "created_ms": list["runs"][0]["created_ms"], "deadline_ms": job.deadline_ms,
            "status_changed_ms": list["runs"][0]["status_changed_ms"], "attempts": 1,
            "worker": "worker", "reply_state": null, "reply_attempts": null
        })
    );
    assert_eq!(
        request(&restarted, Method::GET, &run_path, &dispatcher.token)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&restarted, Method::GET, &run_path, &outsider.token)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let foreign_run = format!("/v1/organizations/{other}/activity/runs/{}", job.run_id);
    assert_eq!(
        request(&restarted, Method::GET, &foreign_run, &outsider.token)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(
            &restarted,
            Method::GET,
            &format!("{activity}/runs/no-run"),
            &reviewer.token
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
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

async fn activity_filter_sets(store: Store) {
    let org = "filter-org";
    let other = "other-filter-org";
    let trigger = "name: filters\non:\n  manual.run: {}\n  github.issue_created: { filters: { from_users: [\"*\"] } }\n  slack.mention: { filters: { from_users: [\"*\"] } }\nrun:\n  target: { workspace: fixture }\n  agent: { provider: fixture }\n  prompt: PRIVATE-FILTER-PROMPT\n";
    for org in [org, other] {
        store.create_org(org, "Filter fixture").unwrap();
        store
            .save_trigger(org, "filters", trigger, Some(0))
            .unwrap();
    }
    let token = store.issue_key(org, vec!["activity".into()]).unwrap().token;
    let worker = store
        .enroll(org, "fixture-worker", ["fixture".into()].into())
        .unwrap();
    let emit = |org, source: &str, key| {
        let mut event = Event::manual(None, "PRIVATE-FILTER-BODY".into(), Default::default());
        event.source = source.into();
        store.ingest(org, None, key, event).unwrap()
    };
    for (source, status) in [
        ("github.issue_created", "failed"),
        ("slack.mention", "succeeded"),
    ] {
        let run = emit(org, source, status);
        assert_eq!(run.run_ids.len(), 1, "{source}: {:?}", run.disposition);
        let job = store
            .claim(&worker.id, &worker.token, now_ms())
            .unwrap()
            .unwrap();
        assert_eq!(job.run_id, run.run_ids[0]);
        store
            .report(
                &worker.id,
                &job.run_id,
                &worker.token,
                Report {
                    lease_token: job.lease_token,
                    status: status.into(),
                    output: Some(json!({"output":"PRIVATE-FILTER-OUTPUT"})),
                    agent_id: None,
                    session_available: false,
                },
                now_ms(),
            )
            .unwrap();
    }
    emit(org, "github.issue_created", "github-queued");
    emit(org, "slack.mention", "slack-queued");
    emit(org, "manual.run", "manual-queued");
    emit(other, "github.issue_created", "foreign-queued");
    for (org, source, key) in [
        (org, "discord.mention", "discord-unmatched"),
        (org, "linear.comment_created", "linear-unmatched"),
        (org, "webhook.received", "webhook-unmatched"),
        (other, "discord.mention", "foreign-unmatched"),
    ] {
        assert_eq!(
            emit(org, source, key).disposition.as_deref(),
            Some("no_trigger_for_source")
        );
    }
    let app = server(store, org);
    let read = |query: String| {
        let app = &app;
        let token = &token;
        async move {
            request(
                app,
                Method::GET,
                &format!("/v1/organizations/{org}/activity?{query}"),
                token,
            )
            .await
        }
    };
    let runs = "view=runs&provider=slack,%20github,slack&status=queued,failed,queued&range=24h&trigger=filters&sort=status&dir=asc&q=FIXTURE&limit=1";
    let mut selected = Vec::new();
    let mut cursor = String::new();
    for page in 1..=3 {
        let (status, list) = read(format!("{runs}{cursor}")).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert!(!list.to_string().contains("PRIVATE-FILTER"));
        assert_eq!(list["runs"].as_array().unwrap().len(), 1);
        let row = &list["runs"][0];
        assert!(row.get("details").is_none());
        assert!(row.get("cursor_rank").is_none());
        selected.push((
            row["source"].as_str().unwrap().to_owned(),
            row["status"].as_str().unwrap().to_owned(),
        ));
        if page < 3 {
            cursor = format!("&cursor={}", list["next_cursor"].as_str().unwrap());
        } else {
            assert!(list["next_cursor"].is_null());
        }
    }
    assert_eq!(
        selected[0],
        ("github.issue_created".into(), "failed".into())
    );
    selected[1..].sort();
    assert_eq!(
        selected[1..],
        [
            ("github.issue_created".into(), "queued".into()),
            ("slack.mention".into(), "queued".into())
        ]
    );

    let unmatched = "view=unmatched&provider=linear,discord&reason=no_trigger_for_source&limit=1";
    let (status, page) = read(unmatched.into()).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["unmatched"].as_array().unwrap().len(), 1);
    let cursor = page["next_cursor"].as_str().unwrap();
    let (status, tail) = read(format!("{unmatched}&cursor={cursor}")).await;
    assert_eq!(status, StatusCode::OK, "{tail}");
    assert_eq!(tail["unmatched"].as_array().unwrap().len(), 1);
    assert!(tail["next_cursor"].is_null());
    let mut sources = [
        &page["unmatched"][0]["source"],
        &tail["unmatched"][0]["source"],
    ];
    sources.sort_by_key(|source| source.as_str());
    assert_eq!(
        sources,
        [&json!("discord.mention"), &json!("linear.comment_created")]
    );

    for query in [
        "view=runs&provider=github,%25",
        "view=runs&provider=github,",
        "view=runs&status=queued,unknown",
        "view=unmatched&status=queued,failed",
    ] {
        assert_eq!(
            read(query.into()).await.0,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}"
        );
    }
    for query in [
        "view=runs&provider=github,slack&status=queued,failed&q=%25",
        "view=runs&provider=github,slack&status=queued,failed&q=PRIVATE-FILTER-OUTPUT",
    ] {
        let (status, list) = read(query.into()).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["runs"], json!([]));
    }
}

async fn activity_duration_sort(store: Store, set_times: impl Fn(&str, &str, i64, i64)) {
    let org = "duration-org";
    store.create_org(org, "Duration fixture").unwrap();
    let token = store.issue_key(org, vec!["activity".into()]).unwrap().token;
    store.save_trigger(org, "duration",
        "name: duration\non:\n  manual.run: {}\nrun:\n  target: { workspace: fixture }\n  agent: { provider: fixture }\n  prompt: private-duration-prompt\n", Some(0)).unwrap();
    let emit = |key, status, created, updated| {
        let receipt = store
            .ingest(
                org,
                None,
                key,
                Event::manual(None, String::new(), Default::default()),
            )
            .unwrap();
        let run = &receipt.run_ids[0];
        set_times(run, status, created, updated);
        run.clone()
    };
    let start = now_ms() - 60_000;
    let first = emit("clock-skew", "failed", start, start - 1);
    let old = emit("old", "failed", start - 1, start + 499);
    let mut tied = [
        emit("tie-one", "failed", start, start + 500),
        emit("tie-two", "failed", start, start + 500),
    ];
    tied.sort();
    let leased = emit("leased", "leased", start, start + 100);
    let running = emit("running", "running", start - 1000, start + 100);
    let missing_start = emit("missing-start", "queued", 0, 0);
    let missing_end = emit("missing-end", "failed", start, 0);
    let app = server(store.clone(), org);
    let read = |query: String| {
        let app = &app;
        let token = &token;
        async move {
            request(
                app,
                Method::GET,
                &format!("/v1/organizations/{org}/activity?{query}"),
                token,
            )
            .await
        }
    };
    let ascending = "view=runs&sort=duration&dir=asc&provider=manual&limit=1";
    let descending = "view=runs&sort=duration&dir=desc&provider=manual&limit=1";
    for (query, expected) in [
        (
            ascending,
            [
                &first,
                &old,
                &tied[0],
                &tied[1],
                &leased,
                &running,
                &missing_start,
                &missing_end,
            ],
        ),
        (
            descending,
            [
                &running,
                &leased,
                &tied[1],
                &tied[0],
                &old,
                &first,
                &missing_end,
                &missing_start,
            ],
        ),
    ] {
        let mut cursor = String::new();
        let mut frozen = None;
        for (index, id) in expected.into_iter().enumerate() {
            let (status, page) = read(format!("{query}{cursor}")).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            let row = &page["runs"][0];
            assert_eq!(row["run_id"].as_str(), Some(id.as_str()), "{page}");
            assert!(row.get("cursor_rank").is_none());
            assert!(!page.to_string().contains("private-duration"));
            let next = page["next_cursor"].as_str();
            if let Some(next) = next {
                let clock: i64 = next.split(':').nth(1).unwrap().parse().unwrap();
                assert_eq!(*frozen.get_or_insert(clock), clock);
                cursor = format!("&cursor={next}");
            } else {
                assert_eq!(index, 7);
            }
            let duration = match id {
                id if id == &first => Some(0),
                id if id == &leased => Some(frozen.unwrap() - start),
                id if id == &running => Some(frozen.unwrap() - start + 1000),
                id if id == &missing_start || id == &missing_end => None,
                _ => Some(500),
            };
            assert_eq!(row["duration_ms"], json!(duration));
        }
    }

    let active = "view=runs&sort=duration&dir=asc&status=leased,running,succeeded&limit=1";
    let (_, first_page) = read(active.into()).await;
    assert_eq!(first_page["runs"][0]["run_id"], leased);
    let cursor = first_page["next_cursor"].as_str().unwrap();
    let as_of: i64 = cursor.split(':').nth(1).unwrap().parse().unwrap();
    set_times(&running, "succeeded", start - 1000, as_of + 1);
    emit("new-run", "running", as_of + 1, as_of + 1);
    let (status, tail) = read(format!("{active}&cursor={cursor}")).await;
    assert_eq!(status, StatusCode::OK, "{tail}");
    assert_eq!(tail["runs"][0]["run_id"], running);
    assert_eq!(tail["runs"][0]["duration_ms"], as_of - start + 1000);
    assert!(tail["next_cursor"].is_null());
    for query in [
        format!("{descending}&cursor={cursor}"),
        format!("view=runs&sort=status&cursor={cursor}"),
        "view=unmatched&sort=duration".to_string(),
    ] {
        assert_eq!(read(query).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    }
}

const SET_SQLITE_TIMES: &str =
    "UPDATE runs SET state=?2,created_ms=?3,status_changed_ms=?4 WHERE id=?1";
const SET_POSTGRES_TIMES: &str =
    "UPDATE runs SET state=$2,created_ms=$3,status_changed_ms=$4 WHERE id=$1";

#[tokio::test]
async fn sqlite_activity_duration_sort_freezes_live_time_and_pages_ties() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("duration.sqlite");
    let store = Store::open(&path, BOOTSTRAP).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    activity_duration_sort(store, |id, state, created, updated| {
        db.execute(SET_SQLITE_TIMES, (id, state, created, updated))
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn sqlite_activity_filter_sets_compose_and_page() {
    let directory = tempfile::tempdir().unwrap();
    activity_filter_sets(Store::open(&directory.path().join("filters.sqlite"), BOOTSTRAP).unwrap())
        .await;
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
                .execute_batch("DROP TABLE workflow_notices; DROP TABLE workflow_outcomes; DROP INDEX runs_conversation; DROP INDEX hub_swarm_schedule_jobs; ALTER TABLE runs DROP COLUMN swarm_schedule; ALTER TABLE runs DROP COLUMN experiment_schedule; ALTER TABLE runs DROP COLUMN conversation_key; DROP TABLE execution_attachments; DROP TABLE project_step_candidates; DROP TABLE project_run_steps; DROP TABLE project_run_sequences; DROP INDEX triggers_public_id; ALTER TABLE triggers DROP COLUMN public_id; DROP TABLE event_replays; PRAGMA user_version=4")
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
    activity_filter_sets(Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
    activity_duration_sort(
        Store::open_postgres(&dsn, BOOTSTRAP).unwrap(),
        |id, state, created, updated| {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        postgres::Client::connect(&dsn, postgres::NoTls)
                            .unwrap()
                            .execute(SET_POSTGRES_TIMES, &[&id, &state, &created, &updated])
                            .unwrap();
                    })
                    .join()
                    .unwrap();
            });
        },
    )
    .await;
}
