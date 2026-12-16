use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use pilsner_hub::{
    catalog::IntegrationCatalog,
    http::{AppState, GitHubIngress, router_with_catalog},
    ingress::NativeIngress,
    project_grants::ProjectGrants,
    store::Store,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-resource-bootstrap-key";
const CONFIG: &str = "/api/v1/configuration-resources";
const SETUP: &str = "/api/v1/setup-resources";
const PRIVATE_WORKSPACE: &str = "/fixture/workspace/private";
const HOOK_SECRET: &[u8] = b"synthetic-ingress-secret-never-returned";

async fn call(
    app: &Router,
    method: Method,
    route: &str,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(route)
        .header("x-request-id", "public-resource-fixture");
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let reply = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(reply.headers()["x-request-id"], "public-resource-fixture");
    assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
    if reply.status() == StatusCode::METHOD_NOT_ALLOWED {
        assert_eq!(reply.headers()[header::ALLOW], "GET");
    }
    if !reply.status().is_success() {
        assert_eq!(
            reply.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }
    let (parts, body) = reply.into_parts();
    let body = to_bytes(body, 64 * 1024).await.unwrap();
    (parts.status, serde_json::from_slice(&body).unwrap())
}

async fn assert_resources(open: impl Fn() -> Store) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("private-resource-catalog.json");
    let store = open();
    let suffix = uuid::Uuid::new_v4().simple();
    let org = format!("catalog-{suffix}");
    let foreign = format!("foreign-{suffix}");
    let empty = format!("empty-{suffix}");
    for org in [&org, &foreign, &empty] {
        store.create_org(org, org).unwrap();
    }
    let key = |org: &str, scope: &str| store.issue_key(org, vec![scope.into()]).unwrap();
    let configure = key(&org, "configure");
    let validator = key(&org, "configuration:validate");
    let wrong_scope = key(&org, "dispatch");
    let foreign_key = key(&foreign, "configuration:validate");
    let empty_key = key(&empty, "configuration:validate");
    let revoked = key(&org, "configuration:validate");
    store.revoke_key(&org, &revoked.id).unwrap();

    let worker = store
        .enroll(&org, "primary-daemon", [PRIVATE_WORKSPACE.into()].into())
        .unwrap();
    let retired = store
        .enroll(&org, "retired-daemon", [PRIVATE_WORKSPACE.into()].into())
        .unwrap();
    store.revoke_worker(&org, &retired.id).unwrap();
    let foreign_worker = store
        .enroll(
            &foreign,
            "foreign-daemon",
            [PRIVATE_WORKSPACE.into()].into(),
        )
        .unwrap();
    let github = GitHubIngress {
        org: org.clone(),
        connection: "fixture".into(),
        secret: HOOK_SECRET.to_vec(),
    };
    std::fs::write(&path, json!({
        "version":1,
        "connections":[{
            "organization":org,"provider":"github","slug":"fixture","accountLogin":"pilsner-test",
            "accountType":"Organization","repositories":["pilsner-test/repo"],
        }]
    }).to_string()).unwrap();
    let boot = |store: Store| {
        let native = NativeIngress::default();
        let catalog = IntegrationCatalog::open(&path, Some(&github), &native).unwrap();
        router_with_catalog(
            AppState {
                store,
                integration: Some(github.clone()),
            },
            native,
            ProjectGrants::default(),
            catalog,
        )
    };
    let app = boot(store.clone());
    let github_public = json!([{
        "slug":"fixture","accountLogin":"pilsner-test","accountType":"Organization",
        "repositories":["pilsner-test/repo"],
    }]);
    let setup = json!({"github":github_public,"discord":[],"slack":[]});
    let config = json!({
        "daemons":[{"id":worker.id,"slug":"primary-daemon"}],
        "github":github_public,"discord":[],"slack":[],"linear":[],
    });
    let blank_setup = json!({"github":[],"discord":[],"slack":[]});
    let blank_config = json!({"daemons":[],"github":[],"discord":[],"slack":[],"linear":[]});
    let foreign_config = json!({
        "daemons":[{"id":foreign_worker.id,"slug":"foreign-daemon"}],
        "github":[],"discord":[],"slack":[],"linear":[],
    });
    for (route, expected, foreign_expected, blank) in [
        (CONFIG, config, foreign_config, blank_config),
        (SETUP, setup, blank_setup.clone(), blank_setup),
    ] {
        for credential in [&configure.token, &validator.token] {
            let (status, value) = call(&app, Method::GET, route, Some(credential)).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(value, expected);
            let text = value.to_string();
            for private in [
                configure.token.as_str(),
                validator.token.as_str(),
                worker.token.as_str(),
                retired.id.as_str(),
                PRIVATE_WORKSPACE,
                path.to_str().unwrap(),
                std::str::from_utf8(HOOK_SECRET).unwrap(),
            ] {
                assert!(!text.contains(private));
            }
        }
        assert_eq!(
            call(&app, Method::GET, route, Some(&foreign_key.token)).await,
            (StatusCode::OK, foreign_expected)
        );
        assert_eq!(
            call(&app, Method::GET, route, Some(&empty_key.token)).await,
            (StatusCode::OK, blank)
        );
        for (credential, status, code) in [
            (None, StatusCode::UNAUTHORIZED, "unauthorized"),
            (
                Some(&revoked.token),
                StatusCode::UNAUTHORIZED,
                "unauthorized",
            ),
            (
                Some(&wrong_scope.token),
                StatusCode::FORBIDDEN,
                "insufficient_scope",
            ),
        ] {
            let (actual, response) =
                call(&app, Method::GET, route, credential.map(String::as_str)).await;
            assert_eq!(actual, status);
            assert_eq!(response["code"], code);
        }
        let (status, error) = call(&app, Method::POST, route, Some(&configure.token)).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(error["code"], "method_not_allowed");
        let reopened = boot(open());
        assert_eq!(
            call(&reopened, Method::GET, route, Some(&validator.token)).await,
            (StatusCode::OK, expected)
        );
    }
}

#[tokio::test]
async fn sqlite_public_resources_are_scoped_and_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("resources.sqlite");
    assert_resources(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_public_resources_are_scoped_and_survive_reopen() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_resources(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}
