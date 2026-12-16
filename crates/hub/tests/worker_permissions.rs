use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use pilsner_hub::{
    http::{AppState, router},
    model::Event,
    store::{NewCredential, Store, now_ms},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-worker-permissions-bootstrap";
const MINT: &str = "/api/v1/daemons/enrollment-tokens";
const WORKSPACE: &str = "ws_0123456789abcdef0123456789abcdef";

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    if body.is_some() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    let response = app
        .clone()
        .oneshot(
            req.body(body.map_or_else(Body::empty, |payload| Body::from(payload.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let (parts, body) = response.into_parts();
    let data = to_bytes(body, 64 * 1024).await.unwrap();
    let data = if data.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&data).unwrap()
    };
    (parts.status, data)
}

async fn mint(app: &Router, supplier: &NewCredential) -> String {
    let (status, body) = call(app, Method::POST, MINT, &supplier.token, None).await;
    assert_eq!(status, StatusCode::CREATED);
    body["token"].as_str().unwrap().to_owned()
}

async fn enroll(app: &Router, supplier: &NewCredential, name: &str) -> NewCredential {
    let grant = mint(app, supplier).await;
    let (status, body) = call(
        app,
        Method::POST,
        "/v1/workers/enroll",
        &grant,
        Some(json!({"name":name})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    serde_json::from_value(body).unwrap()
}

fn offer(revision: i64, workspaces: &[&str], token: Option<&str>) -> Value {
    let mut input = json!({"expectedRevision":revision,"workspaces":workspaces});
    if let Some(token) = token {
        input["enrollmentToken"] = json!(token);
    }
    input
}

async fn change(app: &Router, worker: &NewCredential, input: Value) -> (StatusCode, Value) {
    call(
        app,
        Method::PUT,
        &format!("/v1/workers/{}/permissions", worker.id),
        &worker.token,
        Some(input),
    )
    .await
}

async fn inspect(app: &Router, worker: &NewCredential) -> Value {
    let (status, body) = call(
        app,
        Method::GET,
        &format!("/v1/workers/{}", worker.id),
        &worker.token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn claim(app: &Router, worker: &NewCredential) -> Value {
    let (status, body) = call(
        app,
        Method::POST,
        &format!("/v1/workers/{}/claim", worker.id),
        &worker.token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("job").is_some());
    body["job"].clone()
}

fn queue(store: &Store, org: &str, delivery: &str) -> String {
    let event = Event::manual(None, String::new(), Default::default());
    let receipt = store.ingest(org, Some("check"), delivery, event).unwrap();
    assert_eq!(receipt.run_ids.len(), 1);
    receipt.run_ids[0].clone()
}

async fn exercise(store: Store, expire: impl Fn(&str)) {
    let suffix = uuid::Uuid::new_v4().simple();
    let org = format!("permissions-{suffix}");
    let other = format!("foreign-{suffix}");
    store.create_org(&org, "Permission fixture").unwrap();
    store
        .create_org(&other, "Foreign permission fixture")
        .unwrap();
    let supplier = store
        .issue_key(&org, vec!["daemons:enroll".into()])
        .unwrap();
    let foreign = store
        .issue_key(&other, vec!["daemons:enroll".into()])
        .unwrap();
    let app = router(AppState {
        store: store.clone(),
        integration: None,
    });
    let worker = enroll(&app, &supplier, "identity-only").await;
    let peer = store
        .enroll(&org, "bound-peer", [WORKSPACE.into()].into())
        .unwrap();
    let initial = json!({
        "id":worker.id, "name":"identity-only", "workspaces":[],
        "lastSeenMs":null, "grantRevision":0,
    });
    assert_eq!(inspect(&app, &worker).await, initial);
    let last_seen = now_ms() - 2_000;
    assert!(
        store
            .claim(&worker.id, &worker.token, last_seen)
            .unwrap()
            .is_none()
    );
    for _ in 0..2 {
        assert_eq!(inspect(&app, &worker).await["lastSeenMs"], last_seen);
    }
    let trigger = format!(
        "name: check\non:\n  manual.run: {{}}\nrun:\n  target: {{workspace: {WORKSPACE}}}\n  agent: {{provider: fixture}}\n  prompt: Check\n  max_runtime: 10m\n"
    );
    store
        .save_trigger(&org, "check", &trigger, Some(0))
        .unwrap();
    let run = queue(&store, &org, "before-grant");
    assert!(claim(&app, &worker).await.is_null());

    let grant = mint(&app, &supplier).await;
    assert_eq!(
        call(
            &app,
            Method::PUT,
            &format!("/v1/workers/{}/permissions", worker.id),
            &peer.token,
            Some(offer(0, &[WORKSPACE], Some(&grant)))
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED,
    );
    assert_eq!(
        change(&app, &worker, offer(1, &[WORKSPACE], Some(&grant)))
            .await
            .0,
        StatusCode::CONFLICT,
    );
    let wrong_org = mint(&app, &foreign).await;
    assert_eq!(
        change(&app, &worker, offer(0, &[WORKSPACE], Some(&wrong_org)))
            .await
            .0,
        StatusCode::FORBIDDEN,
    );
    assert_eq!(
        call(
            &app,
            Method::POST,
            "/v1/workers/enroll",
            &wrong_org,
            Some(json!({"name":"foreign-identity"}))
        )
        .await
        .0,
        StatusCode::CREATED,
    );

    let expired = mint(&app, &supplier).await;
    let verifier = base16ct::lower::encode_string(&Sha256::digest(expired.as_bytes()));
    expire(&verifier);
    assert_eq!(
        change(&app, &worker, offer(0, &[WORKSPACE], Some(&expired)))
            .await
            .0,
        StatusCode::UNAUTHORIZED,
    );
    for malformed in [
        offer(0, &[WORKSPACE], None),
        json!({"expectedRevision":0,"workspaces":[WORKSPACE],"enrollmentToken":123}),
        json!({"expectedRevision":0,"workspaces":[WORKSPACE],"enrollmentToken":grant,"extra":true}),
        offer(0, &[WORKSPACE, WORKSPACE], Some(&grant)),
    ] {
        assert_eq!(
            change(&app, &worker, malformed).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(inspect(&app, &worker).await["grantRevision"], 0);

    let (status, granted) = change(&app, &worker, offer(0, &[WORKSPACE], Some(&grant))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(granted["grantRevision"], 1);
    assert_eq!(granted["workspaces"], json!([WORKSPACE]));
    assert_eq!(inspect(&app, &worker).await, granted);
    assert_eq!(
        change(&app, &worker, offer(1, &[WORKSPACE], Some(&grant)))
            .await
            .0,
        StatusCode::UNAUTHORIZED,
    );
    let fresh = mint(&app, &supplier).await;
    assert_eq!(
        change(&app, &worker, offer(1, &[WORKSPACE], Some(&fresh))).await,
        (StatusCode::OK, granted),
    );
    assert_eq!(
        change(&app, &worker, offer(1, &[WORKSPACE], Some(&fresh)))
            .await
            .0,
        StatusCode::UNAUTHORIZED,
    );

    let leased = claim(&app, &worker).await;
    assert_eq!(leased["run_id"], run);
    let (status, revoked) = change(&app, &worker, offer(1, &[], None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(revoked["grantRevision"], 2);
    assert_eq!(revoked["workspaces"], json!([]));
    assert_eq!(inspect(&app, &worker).await, revoked);
    assert_eq!(
        change(&app, &worker, offer(2, &[], None)).await,
        (StatusCode::OK, revoked)
    );
    let path = format!("/v1/workers/{}/runs/{run}", worker.id);
    let completion =
        json!({"lease_token":leased["lease_token"],"status":"succeeded","session_available":false});
    assert_eq!(
        call(&app, Method::POST, &path, &worker.token, Some(completion))
            .await
            .0,
        StatusCode::CONFLICT,
    );
    let activity = store.activity(&org, 10, 0, None).unwrap();
    let interrupted = activity
        .runs
        .iter()
        .find(|entry| entry["run_id"] == run)
        .unwrap();
    assert_eq!(interrupted["status"], "interrupted");
    let next = queue(&store, &org, "after-revoke");
    assert!(claim(&app, &worker).await.is_null());
    assert_eq!(claim(&app, &peer).await["run_id"], next);
}

#[tokio::test]
async fn sqlite_worker_permissions() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("worker-permissions.sqlite");
    let store = Store::open(&db, BOOTSTRAP).unwrap();
    exercise(store, |verifier| {
        let db = rusqlite::Connection::open(&db).unwrap();
        let updated = db
            .execute(
                "UPDATE worker_enrollments SET expires_ms=0 WHERE verifier=?1",
                [verifier],
            )
            .unwrap();
        assert_eq!(updated, 1);
    })
    .await;
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_worker_permissions() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    let store = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(exercise(store, |verifier| {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mut db = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
                        let updated = db
                            .execute(
                                "UPDATE worker_enrollments SET expires_ms=0 WHERE verifier=$1",
                                &[&verifier],
                            )
                            .unwrap();
                        assert_eq!(updated, 1);
                    })
                    .join()
                    .unwrap();
            });
        }));
}
