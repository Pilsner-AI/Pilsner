use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use pilsner_hub::{
    http::{AppState, router},
    store::Store,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-only-public-list-admin-token";
const PATH: &str = "/api/v1/triggers";
const YAML: &str = "name: first\non:\n  webhook.received: {}\nrun:\n  target: { workspace: fixture }\n  agent: { provider: fixture }\n  prompt: public-list-fixture\n";

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    key: Option<&str>,
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("x-request-id", "public-list-fixture");
    if let Some(key) = key {
        request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    assert_eq!(parts.headers["x-request-id"], "public-list-fixture");
    assert_eq!(parts.headers[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(body, 1_000_000).await.unwrap();
    (
        parts.status,
        parts.headers,
        serde_json::from_slice(&body).unwrap(),
    )
}

fn app(store: Store) -> Router {
    router(AppState {
        store,
        integration: None,
    })
}

async fn assert_contract(store: Store) {
    let org = format!("org-{}", uuid::Uuid::new_v4().simple());
    let other = format!("other-{}", uuid::Uuid::new_v4().simple());
    store.create_org(&org, "Primary fixture").unwrap();
    store.create_org(&other, "Other fixture").unwrap();
    let primary = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let foreign = store
        .issue_key(&other, vec!["configure".into()])
        .unwrap()
        .token;
    let unscoped = store
        .issue_key(&org, vec!["activity".into()])
        .unwrap()
        .token;
    let revoked = store.issue_key(&org, vec!["configure".into()]).unwrap();
    store.revoke_key(&org, &revoked.id).unwrap();
    let app = app(store.clone());

    let (_, _, empty) = send(&app, Method::GET, PATH, Some(&primary)).await;
    assert_eq!(empty, json!({"triggers":[]}));
    store.save_trigger(&org, "first", YAML, Some(0)).unwrap();
    let secret = store.rotate_webhook(&org, "first").unwrap();
    let remote = YAML.replace("public-list-fixture", "other-tenant-prompt");
    store
        .save_trigger(&other, "first", &remote, Some(0))
        .unwrap();
    let disabled = YAML.replace("name: first", "name: last\nenabled: false");
    store
        .save_trigger(&org, "last", &disabled, Some(0))
        .unwrap();

    let (status, headers, page) = send(
        &app,
        Method::GET,
        "/api/v1/triggers?limit=1",
        Some(&primary),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    let link = headers[header::LINK].to_str().unwrap();
    assert_eq!(link, "</api/v1/triggers?limit=1&after=first>; rel=\"next\"");
    let id = page["triggers"][0]["id"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(id).is_ok());
    assert_eq!(
        page,
        json!({"triggers":[{"id":id,"name":"first","enabled":true,"format":"single_run","yaml":YAML}]})
    );
    for forbidden in [&primary, &foreign, &secret] {
        assert!(!page.to_string().contains(forbidden));
    }

    let updated = YAML.replace("public-list-fixture", "updated-active-only");
    store
        .save_trigger(&org, "first", &updated, Some(1))
        .unwrap();
    let (_, _, page) = send(&app, Method::GET, PATH, Some(&primary)).await;
    assert_eq!(page["triggers"][0]["id"], id);
    assert_eq!(page["triggers"][0]["yaml"], updated);
    let (_, headers, last) = send(
        &app,
        Method::GET,
        link.split(['<', '>']).nth(1).unwrap(),
        Some(&primary),
    )
    .await;
    assert!(!headers.contains_key(header::LINK));
    assert_eq!(last["triggers"][0]["yaml"], disabled);
    assert_eq!(last["triggers"][0]["enabled"], false);
    let (_, _, foreign_page) = send(&app, Method::GET, PATH, Some(&foreign)).await;
    assert_ne!(foreign_page["triggers"][0]["id"], id);
    assert_eq!(foreign_page["triggers"][0]["yaml"], remote);
    assert_eq!(foreign_page["triggers"].as_array().unwrap().len(), 1);

    for (method, path, key, status, code) in [
        (
            Method::GET,
            PATH,
            None,
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        ),
        (
            Method::GET,
            PATH,
            Some(BOOTSTRAP),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        ),
        (
            Method::GET,
            PATH,
            Some(revoked.token.as_str()),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        ),
        (
            Method::GET,
            PATH,
            Some(unscoped.as_str()),
            StatusCode::FORBIDDEN,
            "insufficient_scope",
        ),
        (
            Method::POST,
            PATH,
            Some(primary.as_str()),
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
        ),
        (
            Method::GET,
            "/api/v1/triggers?limit=0",
            Some(primary.as_str()),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            Method::GET,
            "/api/v1/triggers?limit=51",
            Some(primary.as_str()),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            Method::GET,
            "/api/v1/triggers?limit=1&limit=2",
            Some(primary.as_str()),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            Method::GET,
            "/api/v1/triggers?organization=other",
            Some(primary.as_str()),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            Method::GET,
            "/api/v1/triggers?after=%2F",
            Some(primary.as_str()),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            Method::GET,
            "/api/v1/triggers?after=",
            Some(primary.as_str()),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            Method::GET,
            "/api/v1/triggers?after=",
            None,
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        ),
    ] {
        let (actual, headers, problem) = send(&app, method, path, key).await;
        assert_eq!(actual, status);
        assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
        assert_eq!(problem["code"], code);
        assert_eq!(problem["requestId"], "public-list-fixture");
        if status == StatusCode::UNAUTHORIZED {
            assert_eq!(headers[header::WWW_AUTHENTICATE], "Bearer");
        }
        if status == StatusCode::METHOD_NOT_ALLOWED {
            assert_eq!(headers[header::ALLOW], "GET");
        }
    }
}

#[tokio::test]
async fn sqlite_trigger_exports_are_scoped_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    assert_contract(Store::open(&dir.path().join("list.sqlite"), BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
async fn sqlite_v5_keeps_trigger_identity_after_backfill_and_update() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("migration.sqlite");
    let before = Store::open(&path, BOOTSTRAP).unwrap();
    before.create_org("legacy", "Before migration").unwrap();
    let key = before
        .issue_key("legacy", vec!["configure".into()])
        .unwrap()
        .token;
    before
        .save_trigger("legacy", "first", YAML, Some(0))
        .unwrap();
    let prior = YAML.replace("public-list-fixture", "latest-before-upgrade");
    before
        .save_trigger("legacy", "first", &prior, Some(1))
        .unwrap();
    drop(before);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP INDEX triggers_public_id; ALTER TABLE triggers DROP COLUMN public_id; PRAGMA user_version=5").unwrap();

    let migrated = Store::open(&path, BOOTSTRAP).unwrap();
    let (_, _, page) = send(&app(migrated.clone()), Method::GET, PATH, Some(&key)).await;
    let id = page["triggers"][0]["id"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(id).is_ok());
    assert_eq!(page["triggers"][0]["yaml"], prior);
    let current = migrated
        .save_trigger("legacy", "first", YAML, Some(2))
        .unwrap();
    assert_eq!(current.version, 3);
    drop(migrated);
    let reopened = Store::open(&path, BOOTSTRAP).unwrap();
    let (_, _, page) = send(&app(reopened), Method::GET, PATH, Some(&key)).await;
    assert_eq!(page["triggers"][0]["id"], id);
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM trigger_revisions WHERE org='legacy'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 3);
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 6);
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_trigger_exports_are_scoped_and_bounded() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_contract(Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

#[test]
#[ignore = "requires a fresh PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_v5_preserves_trigger_revisions_across_backfill_pages() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    let mut db = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
    let mut seed = db.transaction().unwrap();
    seed.batch_execute(
        "CREATE TABLE pilsner_hub_schema_version (
        singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK(singleton), version BIGINT NOT NULL
    )",
    )
    .unwrap();
    for schema in [
        include_str!("../src/schema_postgres.sql"),
        include_str!("../src/reply_outbox.sql"),
        include_str!("../src/event_replays.sql"),
    ] {
        seed.batch_execute(schema).unwrap();
    }
    seed.batch_execute(
        "UPDATE pilsner_hub_schema_version SET version=5;
         INSERT INTO organizations VALUES ('north','North',0),('south','South',0);
         INSERT INTO triggers(org,name,active_revision,enabled)
             SELECT id,'rule-' || i,2,TRUE FROM organizations CROSS JOIN generate_series(1,130) i;
         INSERT INTO trigger_revisions
             SELECT org,name,n,'authored-' || n,'{}',0 FROM triggers CROSS JOIN generate_series(1,2) n;"
    ).unwrap();
    seed.commit().unwrap();

    let mut identity = None;
    for _ in 0..2 {
        drop(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
        let rows = db.query(
            "SELECT t.org,t.name,t.public_id,r.authored FROM triggers t
             JOIN trigger_revisions r ON t.org=r.org AND t.name=r.name AND t.active_revision=r.version
             ORDER BY t.org,t.name", &[],
        ).unwrap();
        assert_eq!(rows.len(), 260);
        let ids: Vec<uuid::Uuid> = rows
            .iter()
            .map(|r| {
                assert_eq!(r.get::<_, String>(3), "authored-2");
                uuid::Uuid::parse_str(r.get(2)).unwrap()
            })
            .collect();
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            260
        );
        assert_eq!(identity.get_or_insert_with(|| ids.clone()), &ids);
        let totals = db.query_one(
            "SELECT version, (SELECT count(*) FROM trigger_revisions) FROM pilsner_hub_schema_version",
            &[],
        ).unwrap();
        assert_eq!(totals.get::<_, i64>(0), 6);
        assert_eq!(totals.get::<_, i64>(1), 520);
    }
}
