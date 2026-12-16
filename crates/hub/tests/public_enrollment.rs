use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use chrono::{DateTime, SecondsFormat};
use pilsner_hub::{
    http::{AppState, router},
    model::Event,
    store::{NewCredential, Store},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-enrollment-bootstrap";
const ORG: &str = "enrollment-fixture";
const MINT: &str = "/api/v1/daemons/enrollment-tokens";
const REDEEM: &str = "/v1/workers/enroll";
const RESOURCES: &str = "/api/v1/configuration-resources";
const REQUEST_ID: &str = "public-enrollment-fixture";
const WORKSPACE: &str = "ws_0123456789abcdef0123456789abcdef";

fn fixture() -> (TempDir, Store, Router) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(&directory.path().join("enrollment.sqlite"), BOOTSTRAP).unwrap();
    store.create_org(ORG, "Enrollment fixture").unwrap();
    let app = router(AppState {
        store: store.clone(),
        integration: None,
    });
    (directory, store, app)
}

fn key(store: &Store, scope: &str) -> NewCredential {
    store.issue_key(ORG, vec![scope.into()]).unwrap()
}

async fn request(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    input: Option<&str>,
) -> Response {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("x-request-id", REQUEST_ID);
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if input.is_some() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    app.clone()
        .oneshot(
            req.body(input.map_or_else(Body::empty, |s| Body::from(s.to_owned())))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn read_json(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await.unwrap()).unwrap()
}

async fn mint(app: &Router, supplier: &str) -> String {
    let response = request(app, Method::POST, MINT, Some(supplier), None).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()["x-request-id"], REQUEST_ID);
    let reply = read_json(response).await;
    assert_eq!(reply.as_object().unwrap().len(), 2);
    let expiry = reply["expiresAt"].as_str().unwrap();
    let parsed = DateTime::parse_from_rfc3339(expiry).unwrap();
    assert_eq!(parsed.offset().local_minus_utc(), 0);
    assert_eq!(parsed.to_rfc3339_opts(SecondsFormat::Millis, true), expiry);
    let token = reply["token"].as_str().unwrap();
    assert!(token.len() >= 32);
    assert_ne!(token, supplier);
    token.to_owned()
}

async fn redeem(app: &Router, token: &str, input: Value) -> NewCredential {
    let response = request(
        app,
        Method::POST,
        REDEEM,
        Some(token),
        Some(&input.to_string()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let reply = read_json(response).await;
    assert_eq!(reply.as_object().unwrap().len(), 2);
    let worker: NewCredential = serde_json::from_value(reply).unwrap();
    assert!(!worker.id.is_empty() && !worker.token.is_empty());
    assert_ne!(worker.token, token);
    worker
}

#[tokio::test]
async fn enrollment_token_mint_requires_the_exact_organization_scope_and_post() {
    let (_directory, store, app) = fixture();
    let supplier = key(&store, "daemons:enroll");
    let worker = store
        .enroll(ORG, "legacy-fixture", [WORKSPACE.into()].into())
        .unwrap();

    for (credential, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(BOOTSTRAP), StatusCode::UNAUTHORIZED),
        (Some(worker.token.as_str()), StatusCode::UNAUTHORIZED),
    ] {
        let response = request(&app, Method::POST, MINT, credential, None).await;
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()["x-request-id"], REQUEST_ID);
    }

    for scope in ["workers", "configure", "projects:read", "cli:authorize"] {
        let unrelated = key(&store, scope);
        let response = request(&app, Method::POST, MINT, Some(&unrelated.token), None).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{scope}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let problem = read_json(response).await;
        assert_eq!(problem["code"], "insufficient_scope");
    }

    let wrong_method = request(&app, Method::GET, MINT, Some(&supplier.token), None).await;
    assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(wrong_method.headers()[header::ALLOW], "POST");
    assert_eq!(wrong_method.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(wrong_method.headers()["x-request-id"], REQUEST_ID);
    assert_eq!(read_json(wrong_method).await["code"], "method_not_allowed");

    mint(&app, &supplier.token).await;
}

#[tokio::test]
async fn malformed_enrollment_requests_do_not_consume_the_token_and_replay_cannot_enroll() {
    let (_directory, store, app) = fixture();
    let supplier = key(&store, "daemons:enroll");
    let token = mint(&app, &supplier.token).await;
    let duplicate = json!({"name": "bound", "workspaces": [WORKSPACE, WORKSPACE]}).to_string();
    for invalid in [
        r#"{"name":"bound""#,
        r#"{"name":"bound","name":"duplicated"}"#,
        r#"{"name":"bound","organizationId":"other"}"#,
        r#"{"name":"bound","workspaces":"not-a-list"}"#,
        r#"{"workspaces":[]}"#,
        &duplicate,
    ] {
        assert_eq!(
            request(&app, Method::POST, REDEEM, Some(&token), Some(invalid))
                .await
                .status(),
            StatusCode::BAD_REQUEST,
            "invalid enrollment input was not rejected"
        );
    }
    redeem(
        &app,
        &token,
        json!({"name": "bound", "workspaces": [WORKSPACE]}),
    )
    .await;
    assert_eq!(
        request(
            &app,
            Method::POST,
            REDEEM,
            Some(&token),
            Some(r#"{"name":"replay-with-different-name"}"#),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn revoking_the_supplier_invalidates_its_unused_enrollment_token() {
    let (_directory, store, app) = fixture();
    let supplier = key(&store, "daemons:enroll");
    let token = mint(&app, &supplier.token).await;
    assert_eq!(
        request(
            &app,
            Method::DELETE,
            &format!("/v1/organizations/{ORG}/keys/{}", supplier.id),
            Some(BOOTSTRAP),
            None,
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(
            &app,
            Method::POST,
            REDEEM,
            Some(&token),
            Some(r#"{"name":"revoked-supplier"}"#),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
}

async fn claim(app: &Router, worker: &NewCredential) -> Value {
    let response = request(
        app,
        Method::POST,
        &format!("/v1/workers/{}/claim", worker.id),
        Some(&worker.token),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    read_json(response).await
}

#[tokio::test]
async fn identity_only_enrollment_is_discoverable_but_cannot_claim_work() {
    let (_directory, store, app) = fixture();
    let supplier = key(&store, "daemons:enroll");
    let reader = key(&store, "configuration:validate");
    let token = mint(&app, &supplier.token).await;
    let worker = redeem(&app, &token, json!({"name": "identity-only"})).await;
    let resources = request(&app, Method::GET, RESOURCES, Some(&reader.token), None).await;
    assert_eq!(resources.status(), StatusCode::OK);
    let body = read_json(resources).await;
    assert_eq!(
        body["daemons"],
        json!([{"id": worker.id, "slug": "identity-only"}])
    );

    let token = mint(&app, &supplier.token).await;
    let bound = redeem(
        &app,
        &token,
        json!({"name": "workspace-bound", "workspaces": [WORKSPACE]}),
    )
    .await;
    let trigger = format!(
        "name: enrollment-claim\non:\n  manual.run: {{}}\nrun:\n  target: {{ workspace: {WORKSPACE} }}\n  agent: {{ provider: fixture }}\n  prompt: Enrollment fixture\n  max_runtime: 10m\n"
    );
    store
        .save_trigger(ORG, "enrollment-claim", &trigger, Some(0))
        .unwrap();
    let event: Event = serde_json::from_value(json!({"source": "manual.run"})).unwrap();
    let accepted = store
        .ingest(ORG, Some("enrollment-claim"), "fixture-delivery", event)
        .unwrap();
    assert_eq!(accepted.run_ids.len(), 1);
    assert!(claim(&app, &worker).await["job"].is_null());
    assert_eq!(
        claim(&app, &bound).await["job"]["run_id"],
        accepted.run_ids[0]
    );
}
