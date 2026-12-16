use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use pilsner_hub::{
    http::{AppState, router},
    store::Store,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-webhook-rotation-bootstrap";
const ROTATE: &str = "/api/v1/triggers/webhook-secret";
const HOOK: &str = "name: alerts\non:\n  webhook.received: {}\nrun:\n  target: { workspace: fixture }\n  agent: { provider: fixture }\n  prompt: webhook fixture\n";

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    credential: Option<&str>,
    body: String,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-request-id", "webhook-rotation-fixture")
        .header("idempotency-key", "fixture-webhook-delivery");
    if let Some(credential) = credential {
        request = request.header(header::AUTHORIZATION, format!("Bearer {credential}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    assert_eq!(parts.headers[header::CACHE_CONTROL], "no-store");
    if path == ROTATE {
        assert_eq!(parts.headers["x-request-id"], "webhook-rotation-fixture");
        if !parts.status.is_success() {
            assert_eq!(
                parts.headers[header::CONTENT_TYPE],
                "application/problem+json"
            );
        }
    }
    let bytes = to_bytes(body, 64 * 1024).await.unwrap();
    (parts.status, serde_json::from_slice(&bytes).unwrap())
}

async fn rotate(app: &Router, key: Option<&str>, id: &Value) -> (StatusCode, Value) {
    request(
        app,
        Method::POST,
        ROTATE,
        key,
        json!({"triggerId":id}).to_string(),
    )
    .await
}

async fn assert_rotation(open: impl Fn() -> Store) {
    let store = open();
    let suffix = uuid::Uuid::new_v4().simple();
    let org = format!("webhook-primary-{suffix}");
    let other = format!("webhook-foreign-{suffix}");
    for id in [&org, &other] {
        store.create_org(id, id).unwrap();
        store.save_trigger(id, "alerts", HOOK, None).unwrap();
    }
    let manual = HOOK
        .replace("name: alerts", "name: manual")
        .replace("webhook.received", "manual.run");
    store.save_trigger(&org, "manual", &manual, None).unwrap();
    let key = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let foreign = store
        .issue_key(&other, vec!["configure".into()])
        .unwrap()
        .token;
    let read_only = store
        .issue_key(&org, vec!["activity".into()])
        .unwrap()
        .token;
    let validator = store
        .issue_key(&org, vec!["configuration:validate".into()])
        .unwrap()
        .token;
    let installer = store
        .issue_key(&org, vec!["configuration:install".into()])
        .unwrap()
        .token;
    let revoked = store.issue_key(&org, vec!["configure".into()]).unwrap();
    store.revoke_key(&org, &revoked.id).unwrap();

    let app = router(AppState {
        store: store.clone(),
        integration: None,
    });
    let (status, list) = request(
        &app,
        Method::GET,
        "/api/v1/triggers",
        Some(&validator),
        String::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let id = &list["triggers"][0]["id"];
    assert_eq!(list["triggers"][0]["name"], "alerts");
    assert_eq!(list["triggers"][1]["name"], "manual");
    for (credential, status, code) in [
        (
            Some(validator.as_str()),
            StatusCode::FORBIDDEN,
            "insufficient_scope",
        ),
        (None, StatusCode::UNAUTHORIZED, "unauthorized"),
        (
            Some(revoked.token.as_str()),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        ),
        (
            Some(read_only.as_str()),
            StatusCode::FORBIDDEN,
            "insufficient_scope",
        ),
        (Some(foreign.as_str()), StatusCode::NOT_FOUND, "not_found"),
    ] {
        let (actual, response) = rotate(&app, credential, id).await;
        assert_eq!(actual, status);
        assert_eq!(response["code"], code);
        assert!(response.get("secret").is_none());
    }
    for id in [&list["triggers"][1]["id"], &json!(uuid::Uuid::new_v4())] {
        let (status, response) = rotate(&app, Some(&key), id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(response["code"], "not_found");
    }
    assert_eq!(
        rotate(&app, Some(&key), &json!("project:payments")).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        request(&app, Method::POST, ROTATE, Some(&key), "{".into())
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(&app, Method::GET, ROTATE, Some(&key), String::new())
            .await
            .0,
        StatusCode::METHOD_NOT_ALLOWED
    );

    let (status, first) = rotate(&app, Some(&key), id).await;
    assert_eq!(status, StatusCode::OK);
    let path = format!("/hooks/{org}/alerts");
    assert_eq!(first["path"], path);
    assert_eq!(first.as_object().unwrap().len(), 2);
    let first_secret = first["secret"].as_str().unwrap();
    assert!(!first_secret.is_empty());
    let deliver = |app: Router, token: String| {
        let path = path.clone();
        async move { request(&app, Method::POST, &path, Some(&token), "{}".into()).await }
    };
    let mut first_delivery = deliver(app.clone(), first_secret.to_owned()).await;
    assert_eq!(first_delivery.0, StatusCode::ACCEPTED);
    assert_eq!(first_delivery.1["duplicate"], false);
    first_delivery.1["duplicate"] = json!(true);

    store
        .save_trigger(
            &org,
            "alerts",
            &HOOK.replace("webhook fixture", "updated webhook fixture"),
            None,
        )
        .unwrap();
    let reopened = router(AppState {
        store: open(),
        integration: None,
    });
    assert_eq!(
        deliver(reopened.clone(), first_secret.to_owned()).await,
        first_delivery
    );
    assert_eq!(
        rotate(&reopened, Some(&foreign), id).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        deliver(reopened.clone(), first_secret.to_owned()).await,
        first_delivery
    );

    let (status, second) = rotate(&reopened, Some(&installer), id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["path"], path);
    let second_secret = second["secret"].as_str().unwrap();
    assert!(first_secret != second_secret);
    assert_eq!(
        deliver(app.clone(), first_secret.to_owned()).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        deliver(app.clone(), second_secret.to_owned()).await,
        first_delivery
    );

    let removed_webhook = HOOK.replace("webhook.received", "manual.run");
    store
        .save_trigger(&org, "alerts", &removed_webhook, None)
        .unwrap();
    let (status, response) = rotate(&app, Some(&key), id).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(response["code"], "not_found");
}

#[tokio::test]
async fn sqlite_public_webhook_rotation_checks_scope_and_replaces_secret() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("public-webhook.sqlite");
    assert_rotation(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_public_webhook_rotation_checks_scope_and_replaces_secret() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_rotation(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}
