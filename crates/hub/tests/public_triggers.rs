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

async fn catalog(app: &Router, worker: &pilsner_hub::store::NewCredential) {
    let response = app.clone().oneshot(Request::post(format!("/v1/workers/{}/launch-catalog", worker.id))
        .header(header::AUTHORIZATION, format!("Bearer {}", worker.token))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!([{"workspace":"fixture","providers":[{"id":"fixture","models":{},"modes":[]}]}]).to_string())).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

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
    db.execute_batch("DROP TABLE workflow_notices; DROP TABLE workflow_outcomes; DROP INDEX runs_conversation; DROP INDEX hub_swarm_schedule_jobs; ALTER TABLE runs DROP COLUMN swarm_schedule; ALTER TABLE runs DROP COLUMN experiment_schedule; ALTER TABLE runs DROP COLUMN conversation_key; DROP TABLE execution_attachments; DROP TABLE project_step_candidates; DROP TABLE project_run_steps; DROP TABLE project_run_sequences; DROP INDEX triggers_public_id; ALTER TABLE triggers DROP COLUMN public_id; PRAGMA user_version=5").unwrap();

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
    assert_eq!(version, 32);
    assert_eq!(
        db.query_row("SELECT count(*) FROM trigger_chat_posts", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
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
        let totals = db
            .query_one(
                "SELECT version, (SELECT count(*) FROM trigger_revisions),
                    (SELECT count(*) FROM trigger_implicit_replies),
                    (SELECT count(*) FROM trigger_session_targets),
                    (SELECT count(*) FROM trigger_chat_posts)
             FROM pilsner_hub_schema_version",
                &[],
            )
            .unwrap();
        assert_eq!(totals.get::<_, i64>(0), 32);
        assert_eq!(totals.get::<_, i64>(1), 520);
        assert_eq!(totals.get::<_, i64>(2), 0);
        assert_eq!(totals.get::<_, i64>(3), 0);
        assert_eq!(totals.get::<_, i64>(4), 0);
    }
}

async fn assert_install_contract(
    open: impl Fn() -> Store,
    counts: impl Fn(&str) -> (i64, i64, i64),
) {
    let store = open();
    let org_one = format!("install-one-{}", uuid::Uuid::new_v4().simple());
    let org_two = format!("install-two-{}", uuid::Uuid::new_v4().simple());
    for org in [&org_one, &org_two] {
        store.create_org(org, org).unwrap();
    }
    let key = |org, scope: &str| store.issue_key(org, vec![scope.into()]).unwrap();
    let one = key(&org_one, "configure").token;
    let two = key(&org_two, "configuration:install").token;
    let validation = key(&org_one, "configuration:validate").token;
    let unscoped = key(&org_one, "activity").token;
    let revoked = key(&org_one, "configure");
    store.revoke_key(&org_one, &revoked.id).unwrap();
    let app = app(store.clone());
    let concurrent = crate::app(open());
    let workers = [&org_one, &org_two].map(|org| {
        store
            .enroll(org, "catalog", ["fixture".into()].into())
            .unwrap()
    });
    for worker in &workers {
        catalog(&app, worker).await;
        catalog(&concurrent, worker).await;
    }
    let install = |app: &Router, auth: &str, guard: Option<&str>, body: Value| {
        let mut request = Request::post("/api/v1/triggers/install")
            .header(header::AUTHORIZATION, format!("Bearer {auth}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-request-id", "install-fixture");
        if let Some(guard) = guard {
            request = request.header(header::IF_MATCH, guard);
        }
        let future = app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap());
        async move {
            let (parts, body) = future.await.unwrap().into_parts();
            assert_eq!(parts.headers["x-request-id"], "install-fixture");
            assert_eq!(parts.headers[header::CACHE_CONTROL], "no-store");
            let value: Value =
                serde_json::from_slice(&to_bytes(body, 32_000).await.unwrap()).unwrap();
            if parts.status.is_client_error() {
                assert_eq!(
                    parts.headers[header::CONTENT_TYPE],
                    "application/problem+json"
                );
                assert_eq!(value["requestId"], "install-fixture");
            }
            (parts.status, value)
        }
    };
    let document = json!({"yaml":YAML});
    for (auth, guard, body, expected) in [
        (
            validation.as_str(),
            None,
            document.clone(),
            StatusCode::FORBIDDEN,
        ),
        (BOOTSTRAP, None, document.clone(), StatusCode::UNAUTHORIZED),
        (
            revoked.token.as_str(),
            None,
            document.clone(),
            StatusCode::UNAUTHORIZED,
        ),
        (
            unscoped.as_str(),
            None,
            document.clone(),
            StatusCode::FORBIDDEN,
        ),
        (
            &one,
            None,
            json!({"yaml":YAML,"organization":org_two}),
            StatusCode::BAD_REQUEST,
        ),
        (&one, Some("*"), document.clone(), StatusCode::BAD_REQUEST),
        (
            &one,
            None,
            json!({"yaml":YAML.replace("  webhook.received: {}", "  github.issue_created: {connection: missing}")}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(install(&app, auth, guard, body).await.0, expected);
    }
    assert!(store.list_triggers(&org_one).unwrap().is_empty());
    assert!(store.list_triggers(&org_two).unwrap().is_empty());

    let (a, b) = tokio::join!(
        install(&app, &one, Some("0"), document.clone()),
        install(&concurrent, &one, Some("0"), document.clone())
    );
    assert_eq!(a, b);
    assert_eq!(a.0, StatusCode::CREATED);
    let first = a.1;
    let id = first["triggerId"].as_str().unwrap();
    let revision = first["revisionId"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(id).is_ok());
    assert!(uuid::Uuid::parse_str(revision).is_ok());
    assert_eq!(
        first,
        json!({"triggerId":id,"revisionId":revision,"name":"first","version":1,"active":true})
    );
    let (_, _, listed) = send(&app, Method::GET, PATH, Some(&one)).await;
    assert_eq!(listed["triggers"][0]["id"], id);

    let changed = json!({"yaml":YAML.replace("public-list-fixture", "second-prompt")});
    let (status, second) = install(&app, &one, Some("\"1\""), changed.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(second["version"], 2);
    assert_eq!(second["triggerId"], id);
    assert_ne!(second["revisionId"], revision);
    assert_eq!(install(&app, &one, Some("\"1\""), changed).await.1, second);
    let (status, stale) = install(&app, &one, None, document.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stale["code"], "trigger_conflict");

    let (status, foreign) = install(&app, &two, Some("0"), document.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_ne!(foreign["triggerId"], id);
    assert_eq!(foreign["version"], 1);
    assert_eq!(counts(&org_one), (2, 2, 0));
    assert_eq!(counts(&org_two), (1, 1, 0));

    drop(app);
    drop(concurrent);
    drop(store);
    let reopened = crate::app(open());
    catalog(&reopened, &workers[0]).await;
    let retry = install(
        &reopened,
        &one,
        Some("1"),
        json!({"yaml":YAML.replace("public-list-fixture", "second-prompt")}),
    )
    .await;
    assert_eq!(retry, (StatusCode::CREATED, second));
    let (status, rollback) = install(&reopened, &one, Some("2"), document.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(rollback["triggerId"], id);
    assert_eq!(rollback["version"], 3);
    assert_ne!(rollback["revisionId"], revision);
    drop(reopened);

    let reopened = crate::app(open());
    catalog(&reopened, &workers[0]).await;
    assert_eq!(
        install(&reopened, &one, Some("2"), document).await,
        (StatusCode::CREATED, rollback)
    );
    assert_eq!(counts(&org_one), (3, 3, 0));
    assert_eq!(counts(&org_two), (1, 1, 0));
}

const INSTALL_COUNTS: &str = "SELECT
    (SELECT COUNT(*) FROM trigger_revisions WHERE org=$1 AND name='first'),
    (SELECT COUNT(*) FROM audit WHERE org=$1 AND action='save_trigger' AND subject='first'),
    (SELECT COUNT(*) FROM runs WHERE org=$1)";

#[tokio::test]
async fn public_install_is_scoped_idempotent_and_rejects_stale_replays() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("install.sqlite");
    assert_install_contract(
        || Store::open(&path, BOOTSTRAP).unwrap(),
        |org| {
            rusqlite::Connection::open(&path)
                .unwrap()
                .query_row(INSTALL_COUNTS, [org], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })
                .unwrap()
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_public_install_is_scoped_idempotent_and_rejects_stale_replays() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_install_contract(
        || Store::open_postgres(&dsn, BOOTSTRAP).unwrap(),
        |org| {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mut db = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
                        let row = db.query_one(INSTALL_COUNTS, &[&org]).unwrap();
                        (row.get(0), row.get(1), row.get(2))
                    })
                    .join()
                    .unwrap()
            })
        },
    )
    .await;
}

async fn manual(app: &Router, token: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/manual-runs")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-request-id", "manual-fixture")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    assert_eq!(parts.headers["x-request-id"], "manual-fixture");
    assert_eq!(parts.headers[header::CACHE_CONTROL], "no-store");
    if !parts.status.is_success() {
        assert_eq!(
            parts.headers[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }
    (
        parts.status,
        serde_json::from_slice(&to_bytes(body, 8192).await.unwrap()).unwrap(),
    )
}

async fn assert_manual_contract(open: impl Fn() -> Store) {
    let store = open();
    let one = format!("manual-{}", uuid::Uuid::new_v4().simple());
    let two = format!("manual-{}", uuid::Uuid::new_v4().simple());
    let yaml = YAML.replace(
        "webhook.received: {}",
        "manual.run: {filters: {from_users: [alice]}}",
    );
    for org in [&one, &two] {
        store.create_org(org, org).unwrap();
    }
    let key = |org: &str, scope: &str| store.issue_key(org, vec![scope.into()]).unwrap().token;
    let dispatch_one = key(&one, "runs:dispatch");
    let dispatch_two = key(&two, "dispatch");
    let configure = key(&one, "configure");
    let app = app(store.clone());
    let concurrent = crate::app(open());
    let catalog_worker = store
        .enroll(&one, "catalog", ["fixture".into()].into())
        .unwrap();
    catalog(&app, &catalog_worker).await;
    let install = app
        .clone()
        .oneshot(
            Request::post("/api/v1/triggers/install")
                .header(header::AUTHORIZATION, format!("Bearer {configure}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"yaml":yaml}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(install.status(), StatusCode::CREATED);
    let installed: Value =
        serde_json::from_slice(&to_bytes(install.into_body(), 8192).await.unwrap()).unwrap();
    let revision = &installed["revisionId"];
    let input = json!({"projectSlug":"ignored-standalone","expectedVersionId":revision,"trigger":"first",
        "actor":" alice ","deliveryKey":" retry this ","input":"invoke"});
    for (key, expected) in [
        (&configure, StatusCode::FORBIDDEN),
        (&BOOTSTRAP.to_owned(), StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(manual(&app, key, input.clone()).await.0, expected);
    }
    assert_eq!(
        manual(&app, &dispatch_two, input.clone()).await.1["code"],
        "project_not_found"
    );
    let mut denied = input.clone();
    denied["actor"] = json!("bob");
    assert_eq!(
        manual(&app, &dispatch_one, denied).await.1["code"],
        "actor_forbidden"
    );
    let mut stale = input.clone();
    stale["expectedVersionId"] = json!(uuid::Uuid::new_v4());
    assert_eq!(
        manual(&app, &dispatch_one, stale).await.1["code"],
        "configuration_changed"
    );

    let (first, second) = tokio::join!(
        manual(&app, &dispatch_one, input.clone()),
        manual(&concurrent, &dispatch_one, input.clone())
    );
    assert_eq!(first, second);
    assert_eq!(first.0, StatusCode::OK);
    let body = first.1;
    for field in ["providerEventReceiptId", "triggerRunId"] {
        assert!(uuid::Uuid::parse_str(body[field].as_str().unwrap()).is_ok());
    }
    assert_eq!(
        body,
        json!({"deliveryKey":"retry this","providerEventReceiptId":body["providerEventReceiptId"],
        "triggerRunId":body["triggerRunId"],"configuredTriggerName":"first","workflowStatus":"running"})
    );
    let mut changed = input.clone();
    changed["input"] = json!("different");
    assert_eq!(
        manual(&app, &dispatch_one, changed).await.1["code"],
        "dispatch_conflict"
    );
    let mut invalid = input.clone();
    invalid["input"] = json!({"undeclared":"fixture"});
    invalid["deliveryKey"] = json!("invalid-input");
    let bad = manual(&app, &dispatch_one, invalid.clone()).await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST);
    assert_eq!(bad.1["code"], "invalid_input");
    assert_eq!(manual(&app, &dispatch_one, invalid).await, bad);

    store.save_trigger(&two, "first", &yaml, Some(0)).unwrap();
    let mut other = input.clone();
    other.as_object_mut().unwrap().remove("expectedVersionId");
    let foreign = manual(&concurrent, &dispatch_two, other).await;
    assert_eq!(foreign.0, StatusCode::OK);
    assert_ne!(foreign.1["triggerRunId"], body["triggerRunId"]);
    assert_ne!(
        foreign.1["providerEventReceiptId"],
        body["providerEventReceiptId"]
    );
    store
        .save_trigger(
            &one,
            "first",
            &yaml.replace("name: first", "name: first\nenabled: false"),
            Some(1),
        )
        .unwrap();
    let no_actor = yaml
        .replace("name: first", "name: empty-actors")
        .replace("from_users: [alice]", "from_users: []");
    store
        .save_trigger(&one, "empty-actors", &no_actor, Some(0))
        .unwrap();
    let forbidden = json!({"projectSlug":"standalone","trigger":"empty-actors",
        "actor":"alice","deliveryKey":"empty-actors","input":null});
    assert_eq!(
        manual(&app, &dispatch_one, forbidden).await.1["code"],
        "actor_forbidden"
    );
    let worker = store
        .enroll(&one, "worker", ["fixture".into()].into())
        .unwrap();
    catalog(&app, &worker).await;
    let now = pilsner_hub::store::now_ms();
    let job = store
        .claim(&worker.id, &worker.token, now)
        .unwrap()
        .unwrap();
    assert_eq!(job.run_id, body["triggerRunId"]);
    store
        .report(
            &worker.id,
            &job.run_id,
            &worker.token,
            pilsner_hub::store::Report {
                lease_token: job.lease_token,
                status: "succeeded".into(),
                output: None,
                agent_id: None,
                session_available: false,
            },
            now,
        )
        .unwrap();
    assert!(
        store
            .claim(&worker.id, &worker.token, now)
            .unwrap()
            .is_none()
    );
    drop(app);
    drop(concurrent);
    drop(store);
    let retry = manual(&crate::app(open()), &dispatch_one, input).await;
    assert_eq!(retry.0, StatusCode::OK);
    assert_eq!(retry.1["triggerRunId"], body["triggerRunId"]);
    assert_eq!(retry.1["workflowStatus"], "succeeded");
}

#[tokio::test]
async fn sqlite_public_manual_runs_are_scoped_and_durable() {
    let dir = tempfile::tempdir().unwrap();
    assert_manual_contract(|| Store::open(&dir.path().join("manual.sqlite"), BOOTSTRAP).unwrap())
        .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_public_manual_runs_are_scoped_and_durable() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    assert_manual_contract(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}
