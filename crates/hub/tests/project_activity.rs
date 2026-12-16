use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use pilsner_hub::{
    http::{AppState, router_with_project_grants},
    ingress::NativeIngress,
    model::Event,
    project_grants::ProjectGrants,
    store::Store,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-project-activity-bootstrap";
const WS: &str = "ws_fixture";
const PROJECT: &str = "fixture-project";

async fn request(
    app: &Router,
    path: &str,
    key: &str,
    body: Option<Value>,
    expected: StatusCode,
) -> Value {
    let req = Request::builder()
        .method(if body.is_some() { "POST" } else { "GET" })
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    let value: Value = serde_json::from_slice(&to_bytes(body, 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(parts.status, expected, "{value}");
    value
}

async fn activity(store: Store) {
    let temp = tempfile::tempdir().unwrap();
    let org = format!("activity-{}", uuid::Uuid::new_v4().simple());
    let other = format!("activity-{}", uuid::Uuid::new_v4().simple());
    let path = temp.path().join("grants.json");
    let grants = [&org, &other].map(|org| json!({
        "organization":org,"projectSlug":PROJECT,"environments":{
            "fixture":{"daemon":"fixture","workspaceId":WS,"cwd":"/fixture/workspace","providers":["codex"]},
            "audit":{"daemon":"audit-only","workspaceId":"ws_audit","cwd":"/fixture/audit","providers":["fixture"]}
        },
    }));
    std::fs::write(&path, json!({"version":1,"projects":grants}).to_string()).unwrap();
    let app = router_with_project_grants(
        AppState {
            store: store.clone(),
            integration: None,
        },
        NativeIngress::default(),
        ProjectGrants::open(&path).unwrap(),
    );
    for org in [&org, &other] {
        store.create_org(org, org).unwrap();
        let worker = store.enroll(org, "fixture", [WS.into()].into()).unwrap();
        let claimed = app
            .clone()
            .oneshot(
                Request::post(format!("/v1/workers/{}/claim", worker.id))
                    .header(header::AUTHORIZATION, format!("Bearer {}", worker.token))
                    .header("x-pilsner-project-binding", "1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(claimed.status(), StatusCode::OK);
    }
    let key = |org: &str| {
        store
            .issue_key(
                org,
                vec!["configure".into(), "dispatch".into(), "activity".into()],
            )
            .unwrap()
            .token
    };
    let auth = key(&org);
    let foreign = key(&other);
    let install_and_run = |name: &'static str, key: String| {
        let app = app.clone();
        async move {
            // The first workflow has a different provider and an offline worker.
            // Dispatch and history must use the requested workflow's own binding.
            let mut bundle = json!({
                "projectSlug":PROJECT,"files":[
                    {"path":".paseo/hub.yml","content":"environments:\n  fixture:\n    kind: daemon\n    daemon: fixture\n    cwd: /fixture/workspace\n  audit:\n    kind: daemon\n    daemon: audit-only\n    cwd: /fixture/audit\nagents:\n  fixture:\n    provider: codex\n  audit:\n    provider: fixture\n"},
                    {"path":".paseo/workflows/audit.yml","content":"name: audit\non: manual.run\nsteps:\n  - id: check\n    environment: audit\n    agent: audit\n    prompt: Private audit fixture\n"},
                    {"path":".paseo/workflows/run.yml","content":format!("name: {name}\non: manual.run\nsteps:\n  - id: run\n    environment: fixture\n    agent: fixture\n    prompt: Fixture\n")}
                ]
            });
            let result = request(
                &app,
                "/api/v1/configurations/install",
                &key,
                Some(bundle.clone()),
                StatusCode::CREATED,
            )
            .await;
            bundle["files"].as_array_mut().unwrap().reverse();
            assert_eq!(
                request(
                    &app,
                    "/api/v1/configurations/install",
                    &key,
                    Some(bundle),
                    StatusCode::CREATED
                )
                .await,
                result
            );
            let unavailable = request(
                &app,
                "/api/v1/manual-runs",
                &key,
                Some(json!({
                    "projectSlug":PROJECT,"expectedVersionId":result["versionId"],
                    "trigger":"audit","actor":"fixture","deliveryKey":name,"input":null
                })),
                StatusCode::CONFLICT,
            )
            .await;
            assert_eq!(unavailable["code"], "daemon_offline");
            request(
                &app,
                "/api/v1/manual-runs",
                &key,
                Some(json!({
                    "projectSlug":PROJECT,"expectedVersionId":result["versionId"],
                    "trigger":name,"actor":"fixture","deliveryKey":name,"input":null
                })),
                StatusCode::OK,
            )
            .await["triggerRunId"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let old = install_and_run("old-workflow", auth.clone()).await;
    let new = install_and_run("new-workflow", auth.clone()).await;
    let secret = install_and_run("other-org-workflow", foreign.clone()).await;
    store.save_trigger(&org, "old-workflow", "name: old-workflow\non:\n  manual.run: {}\nrun:\n  target:\n    workspace: ws_fixture\n  agent:\n    provider: codex\n  prompt: Standalone fixture\n  max_runtime: 1h\n", Some(0)).unwrap();
    let standalone = store
        .ingest(
            &org,
            Some("old-workflow"),
            "standalone",
            Event::manual(None, "fixture".into(), Default::default()),
        )
        .unwrap()
        .run_ids
        .remove(0);

    let base = format!("/v1/organizations/{org}/activity");
    let runs = format!("{base}?view=runs");
    let detail = request(
        &app,
        &format!("{base}/runs/{old}"),
        &auth,
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(detail["trigger"], "old-workflow");
    assert_eq!(detail["project_slug"], PROJECT);
    assert_eq!(detail["revision"], 1);
    let denied = request(
        &app,
        &format!("{base}/runs/{secret}"),
        &auth,
        None,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert!(!denied.to_string().contains("other-org-workflow"));

    for (filters, expected) in [
        (
            "&project=fixture-project&trigger=old-workflow",
            vec![old.as_str()],
        ),
        (
            "&project=fixture-project&q=NEW-WORKFLOW",
            vec![new.as_str()],
        ),
        ("&q=fixture-project", vec![old.as_str(), new.as_str()]),
        (
            "&trigger=old-workflow",
            vec![old.as_str(), standalone.as_str()],
        ),
        ("&q=project%3Afixture-project", vec![]),
        ("&q=other-org-workflow", vec![]),
    ] {
        let value = request(
            &app,
            &format!("{runs}{filters}"),
            &auth,
            None,
            StatusCode::OK,
        )
        .await;
        let mut actual = value["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["run_id"].as_str().unwrap())
            .collect::<Vec<_>>();
        let mut expected = expected;
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected, "{filters}");
    }
    let legacy = request(&app, &base, &auth, None, StatusCode::OK).await;
    let rows = legacy["runs"].as_array().unwrap();
    let original = rows.iter().find(|r| r["run_id"] == old).unwrap();
    let standalone = rows.iter().find(|r| r["run_id"] == standalone).unwrap();
    assert_eq!(original["trigger"], "old-workflow");
    assert_eq!(standalone["trigger"], "old-workflow");
    assert!(!standalone.as_object().unwrap().contains_key("project_slug"));
}

#[tokio::test]
async fn sqlite_project_activity() {
    let temp = tempfile::tempdir().unwrap();
    activity(Store::open(&temp.path().join("activity.sqlite"), BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_project_activity() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    activity(Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}
