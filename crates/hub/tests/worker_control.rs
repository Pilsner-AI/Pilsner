use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use pilsner_hub::{
    http::{AppState, router},
    model::Event,
    store::{Store, now_ms},
};
use serde_json::{Value, json};
use tower::ServiceExt;

async fn call(app: &Router, method: Method, id: &str, token: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(format!("/v1/workers/{id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 8192).await.unwrap();
    let payload = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (parts.status, payload)
}

const BOOTSTRAP: &str = "synthetic-worker-control-bootstrap";

async fn exercise(store: Store) -> String {
    store.create_org("demo", "Demo").unwrap();
    let org_key = store.issue_key("demo", vec!["workers".into()]).unwrap();
    let worker = store
        .enroll("demo", "one", ["fixture".into()].into())
        .unwrap();
    let peer = store
        .enroll("demo", "two", ["fixture".into()].into())
        .unwrap();
    let app = router(AppState {
        store: store.clone(),
        integration: None,
    });
    for credential in [BOOTSTRAP, &org_key.token, &peer.token] {
        for method in [Method::GET, Method::DELETE] {
            assert_eq!(
                call(&app, method, &worker.id, credential).await.0,
                StatusCode::UNAUTHORIZED
            );
        }
    }
    assert_eq!(
        call(&app, Method::GET, &worker.id, &worker.token).await,
        (
            StatusCode::OK,
            json!({"id":worker.id,"name":"one","workspaces":["fixture"],"grantRevision":0,"lastSeenMs":null})
        )
    );
    store.save_trigger("demo", "check",
        "name: check\non:\n  manual.run: {}\nrun:\n  target: {workspace: fixture}\n  agent: {provider: fixture}\n  prompt: Check\n", None).unwrap();
    let event = Event::manual(None, String::new(), Default::default());
    let receipt = store
        .ingest("demo", Some("check"), "fixture", event)
        .unwrap();
    let now = now_ms();
    let job = store
        .claim(&worker.id, &worker.token, now)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.run_ids, [job.run_id]);
    for _ in 0..2 {
        let (status, body) = call(&app, Method::GET, &worker.id, &worker.token).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["lastSeenMs"], now);
    }

    for _ in 0..2 {
        assert_eq!(
            call(&app, Method::DELETE, &worker.id, &worker.token).await,
            (StatusCode::NO_CONTENT, Value::Null)
        );
    }
    assert_eq!(
        call(&app, Method::GET, &worker.id, &worker.token).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, Method::DELETE, &worker.id, &peer.token).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert!(store.claim(&peer.id, &peer.token, now).unwrap().is_none());
    receipt.run_ids[0].clone()
}

#[tokio::test]
async fn worker_self_control_requires_its_credential_and_does_not_renew_presence() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("workers.sqlite");
    let run = exercise(Store::open(&db, BOOTSTRAP).unwrap()).await;
    let sqlite = rusqlite::Connection::open(&db).unwrap();
    let (state, audits): (String, i64) = sqlite.query_row(
        "SELECT state,(SELECT count(*) FROM audit WHERE action='revoke_worker') FROM runs WHERE id=?1",
        [&run], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(state, "interrupted");
    assert_eq!(audits, 1);
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_worker_self_control() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    let store = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    let run = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(exercise(store));
    let mut db = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
    let row = db.query_one(
        "SELECT state,(SELECT count(*) FROM audit WHERE action='revoke_worker') FROM runs WHERE id=$1",
        &[&run],
    ).unwrap();
    assert_eq!(row.get::<_, String>(0), "interrupted");
    assert_eq!(row.get::<_, i64>(1), 1);
}
