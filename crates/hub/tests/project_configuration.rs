use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use pilsner_hub::{
    http::{AppState, router, router_with_project_grants},
    ingress::NativeIngress,
    project_grants::ProjectGrants,
    store::Store,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const URL: &str = "/api/v1/configurations/validate";
const PROJECTS: &str = "/api/v1/projects";
const HUB: &str = "name: payments\nenvironments:\n  runner:\n    kind: daemon\n    daemon: primary\n    cwd: /workspace/payments\nagents:\n  default:\n    provider: codex\n";
const FLOW: &str = "name: deploy\non: manual.run\nmax_runtime: 1h\nsteps:\n  - id: deploy\n    environment: runner\n    max_runtime: 30m\n    idle_timeout: 5m\n    agent: default\n    prompt: Review the fixture\n";

fn bundle(hub: &str, flow: &str) -> Value {
    json!({"projectSlug":"payments","files":[
        {"path":".paseo/hub.yml","content":hub},
        {"path":".paseo/workflows/deploy.yml","content":flow}
    ]})
}

async fn post(app: &Router, key: &str, body: Value) -> (StatusCode, Value) {
    call(
        app,
        key,
        Request::post(URL)
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

async fn projects(app: &Router, key: &str) -> (StatusCode, Value) {
    call(
        app,
        key,
        Request::get(PROJECTS).body(Body::empty()).unwrap(),
    )
    .await
}

async fn call(app: &Router, key: &str, mut request: Request<Body>) -> (StatusCode, Value) {
    let headers = request.headers_mut();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {key}").parse().unwrap(),
    );
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    headers.insert("x-request-id", "project-fixture".parse().unwrap());
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.headers()["x-request-id"], "project-fixture");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let (parts, body) = response.into_parts();
    let value = serde_json::from_slice(&to_bytes(body, 256 * 1024).await.unwrap()).unwrap();
    (parts.status, value)
}

const BOOTSTRAP: &str = "synthetic-project-bootstrap-fixture";
const COUNTS: &str = "SELECT
    (SELECT COUNT(*) FROM triggers),
    (SELECT COUNT(*) FROM trigger_revisions),
    (SELECT COUNT(*) FROM receipts),
    (SELECT COUNT(*) FROM runs),
    (SELECT COUNT(*) FROM audit)";

async fn assert_contract(open: impl Fn() -> Store, counts: impl Fn() -> [i64; 5]) {
    let temp = tempfile::tempdir().unwrap();
    let store = open();
    let suffix = uuid::Uuid::new_v4().simple();
    let primary = format!("primary-{suffix}");
    let other = format!("other-{suffix}");
    let empty = format!("empty-{suffix}");
    for org in [&primary, &other, &empty] {
        store.create_org(org, org).unwrap();
    }
    let configure = |org: &str| {
        store
            .issue_key(org, vec!["configure".into()])
            .unwrap()
            .token
    };
    let key = configure(&primary);
    let foreign = configure(&other);
    let no_project = configure(&empty);
    let list_key = |org: &str| {
        store
            .issue_key(org, vec!["projects:read".into()])
            .unwrap()
            .token
    };
    let reader = list_key(&primary);
    let other_reader = list_key(&other);
    let empty_reader = list_key(&empty);
    let validator = store
        .issue_key(&primary, vec!["configuration:validate".into()])
        .unwrap()
        .token;
    let installer = store
        .issue_key(&primary, vec!["configuration:install".into()])
        .unwrap()
        .token;
    let read_only = store
        .issue_key(&primary, vec!["activity".into()])
        .unwrap()
        .token;
    let revoked = store.issue_key(&primary, vec!["configure".into()]).unwrap();
    store.revoke_key(&primary, &revoked.id).unwrap();
    let state = AppState {
        store,
        integration: None,
    };
    let config = temp.path().join("grants.json");
    std::fs::write(
        &config,
        json!({"version":1,"projects":[
            {"organization":primary,"projectSlug":"payments","name":"Accounts","environments":{
                "runner":{"daemon":"primary","cwd":"/workspace/payments","providers":["codex"]}}},
            {"organization":primary,"projectSlug":"archive-tools","environments":{
                "runner":{"daemon":"primary","cwd":"/workspace/archive","providers":["codex"]}}},
            {"organization":other,"projectSlug":"payments","environments":{
                "runner":{"daemon":"foreign","cwd":"/hidden/foreign","providers":["fixture"]}}}
        ]})
        .to_string(),
    )
    .unwrap();
    let unconfigured = router(state.clone());
    let (status, body) = post(&unconfigured, &key, bundle(HUB, FLOW)).await;
    assert_eq!(
        (status, &body["code"]),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            &json!("project_grants_unavailable")
        )
    );
    let grants = ProjectGrants::open(&config).unwrap();
    let app = router_with_project_grants(state, NativeIngress::default(), grants.clone());
    let peer = router_with_project_grants(
        AppState {
            store: open(),
            integration: None,
        },
        NativeIngress::default(),
        grants,
    );
    // Files are loaded at startup. A request cannot replace the operator's active grants.
    std::fs::write(&config, "{}").unwrap();

    let baseline = counts();
    let content = bundle(HUB, FLOW);
    let (status, directory) = projects(&app, &reader).await;
    assert_eq!(status, StatusCode::OK);
    let ids = [0, 1]
        .map(|i| uuid::Uuid::parse_str(directory["projects"][i]["id"].as_str().unwrap()).unwrap());
    assert_ne!(ids[0], ids[1]);
    assert_eq!(
        directory,
        json!({"projects":[
            {"id":ids[0],"name":"Accounts","slug":"payments"},
            {"id":ids[1],"name":"archive-tools","slug":"archive-tools"},
        ]})
    );
    assert_eq!(projects(&peer, &reader).await.1, directory);
    let foreign_list = projects(&app, &other_reader).await.1;
    assert_eq!(foreign_list["projects"].as_array().unwrap().len(), 1);
    assert_eq!(foreign_list["projects"][0]["name"], "payments");
    assert_ne!(
        foreign_list["projects"][0]["id"],
        directory["projects"][0]["id"]
    );
    for (router, token) in [(&app, &empty_reader), (&unconfigured, &reader)] {
        assert_eq!(
            projects(router, token).await,
            (StatusCode::OK, json!({"projects":[]}))
        );
    }
    for unauthorized in [&key, &read_only] {
        assert_eq!(projects(&app, unauthorized).await.0, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        projects(&app, &revoked.token).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(&app, &reader, content.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            &reader,
            Request::post(PROJECTS).body(Body::empty()).unwrap()
        )
        .await
        .0,
        StatusCode::METHOD_NOT_ALLOWED
    );
    let accepted = (
        StatusCode::OK,
        json!({"projectSlug":"payments","valid":true}),
    );
    let partial_path = ".paseo/workflows/partials/shared.md";
    let flow_with_partial = FLOW.replace(
        "prompt: Review the fixture",
        "prompt: [{text: Review the fixture}, {include: partials/shared.md}]",
    );
    let with_partial = |flow: &str, path: &str, content: &str| {
        let mut request = bundle(HUB, flow);
        request["files"]
            .as_array_mut()
            .unwrap()
            .push(json!({"path":path,"content":content}));
        request
    };
    let good = with_partial(
        &flow_with_partial,
        partial_path,
        "Synthetic partial content",
    );
    assert_eq!(post(&app, &key, good.clone()).await, accepted);
    let input_workflow = |rules: &str, partial: &str| {
        let flow = flow_with_partial.replace("steps:", &format!("inputs:\n{rules}\nsteps:"));
        with_partial(&flow, partial_path, partial)
    };
    let required = "  stage: {type: string, required: true, choices: [test, prod]}";
    let reference = "Review ${{ paseo.inputs.stage }}";
    assert_eq!(
        post(&app, &key, input_workflow(required, reference)).await,
        accepted
    );
    for bad in [
        input_workflow(required, "Review ${{ paseo.inputs.unknown }}"),
        input_workflow(required, "Review ${{ paseo.inputs.stage"),
        input_workflow(&format!("{required}\n{required}"), reference),
        input_workflow("  stage: {type: string, default: null}", reference),
        input_workflow("  stage: {type: string, choices: null}", reference),
        input_workflow("  stage: {type: string, choices: []}", reference),
        input_workflow(
            "  stage: {type: number, default: private-fixture}",
            reference,
        ),
        input_workflow(
            "  stage: {type: boolean, required: true, default: false}",
            reference,
        ),
        input_workflow(
            "  stage: {type: string, choices: [one, two], default: three}",
            reference,
        ),
        input_workflow("  stage: {type: string, choices: [one, 2]}", reference),
        input_workflow("  stage: {type: string, extra: value}", reference),
    ] {
        let result = post(&app, &key, bad).await;
        assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(result.1["code"], "invalid_bundle");
        assert!(!result.1.to_string().contains("private-fixture"));
    }
    let mut many = String::new();
    for n in 0..128 {
        many.push_str(&format!("  item-{n}: {{type: string}}\n"));
    }
    assert_eq!(
        post(&app, &key, input_workflow(&many, "Bounded")).await,
        accepted
    );
    many.push_str("  overflow: {type: string}");
    assert_eq!(
        post(&app, &key, input_workflow(&many, "Bounded")).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut duplicate = good;
    duplicate["files"].as_array_mut().unwrap().push(json!({
        "path":partial_path,"content":"Duplicate partial"
    }));
    for bad in [
        bundle(HUB, &flow_with_partial),
        duplicate,
        with_partial(FLOW, partial_path, "Unreferenced fixture"),
        with_partial(
            &flow_with_partial,
            ".paseo/workflows/partials/../shared.md",
            "Invalid",
        ),
        with_partial(&flow_with_partial, partial_path, &"x".repeat(65_536)),
        bundle(
            HUB,
            &FLOW.replace(
                "prompt: Review the fixture",
                "prompt: [{text: text, include: partials/shared.md}]",
            ),
        ),
    ] {
        let result = post(&app, &key, bad).await;
        assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(result.1["code"], "invalid_bundle");
        assert!(!result.1.to_string().contains("Synthetic partial content"));
    }
    let second = FLOW.replace("name: deploy", "name: second");
    let multiple = |path: &str, content: &str| {
        let mut request = bundle(HUB, FLOW);
        request["files"].as_array_mut().unwrap().push(json!({
            "path": path, "content": content,
        }));
        request
    };
    // The filename is not required to match the declared workflow name.
    let valid = multiple(".paseo/workflows/other.yml", &second);
    assert_eq!(post(&app, &key, valid.clone()).await, accepted);
    let mut reordered = valid;
    reordered["files"].as_array_mut().unwrap().reverse();
    assert_eq!(post(&app, &key, reordered).await, accepted);

    for bad in [
        multiple(".paseo/workflows/second.yml", "steps: ["),
        multiple(".paseo/workflows/second.yml", FLOW),
        multiple(".paseo/workflows/deploy.yml", &second),
        multiple(".paseo/hub.yml", HUB),
    ] {
        let result = post(&app, &key, bad).await;
        assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(result.1["code"], "invalid_bundle");
    }
    let denied = multiple(
        ".paseo/workflows/second.yml",
        &second.replace("environment: runner", "environment: unavailable"),
    );
    let result = post(&app, &key, denied).await;
    assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(result.1["code"], "invalid_configuration");

    let mut boundary = bundle(HUB, FLOW);
    let files = boundary["files"].as_array_mut().unwrap();
    for n in 0..31 {
        let name = format!("flow-{n}");
        files.push(json!({
            "path": format!(".paseo/workflows/{name}.yml"),
            "content": FLOW.replace("name: deploy", &format!("name: {name}")),
        }));
    }
    assert_eq!(post(&app, &key, boundary.clone()).await, accepted);
    boundary["files"].as_array_mut().unwrap().push(json!({
        "path": ".paseo/workflows/overflow.yml",
        "content": FLOW.replace("name: deploy", "name: overflow"),
    }));
    let result = post(&app, &key, boundary).await;
    assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(result.1["code"], "invalid_bundle");

    assert_eq!(counts(), baseline);
    let (a, b) = tokio::join!(
        post(&app, &key, content.clone()),
        post(&peer, &key, content.clone())
    );
    assert_eq!(a, accepted);
    assert_eq!(b, accepted);
    assert_eq!(post(&app, &validator, content.clone()).await, accepted);
    let selected =
        format!("{HUB}    mode: review\n    model: vendor/review\n    thinkingOptionId: high\n");
    assert_eq!(
        post(&app, &validator, bundle(&selected, FLOW)).await,
        accepted
    );
    for setting in [
        "mode: --extra",
        "thinkingOptionId: 'a b'",
        "model: ../other",
        "options: {unrecognized: true}",
    ] {
        let bad = format!("{HUB}    {setting}\n");
        let denied = post(&app, &validator, bundle(&bad, FLOW)).await;
        assert_eq!(denied.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(denied.1["code"], "invalid_bundle");
    }
    assert_eq!(
        post(&app, &installer, content.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    let mut inferred = content.clone();
    inferred.as_object_mut().unwrap().remove("projectSlug");
    assert_eq!(post(&app, &key, inferred).await, accepted);

    assert_eq!(
        post(&app, &read_only, content.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&app, &revoked.token, content.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(&app, &no_project, content.clone()).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, denial) = post(&app, &foreign, content.clone()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(denial["code"], "invalid_configuration");
    assert!(!denial.to_string().contains("/hidden/foreign"));
    let foreign_hub = HUB
        .replace("daemon: primary", "daemon: foreign")
        .replace("/workspace/payments", "/hidden/foreign")
        .replace("provider: codex", "provider: fixture");
    assert_eq!(
        post(&peer, &foreign, bundle(&foreign_hub, FLOW)).await,
        accepted
    );
    assert_eq!(
        post(&peer, &key, bundle(&foreign_hub, FLOW)).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    for body in [
        bundle(
            &HUB.replace("/workspace/payments", "/workspace/another"),
            FLOW,
        ),
        bundle(&HUB.replace("daemon: primary", "daemon: foreign"), FLOW),
        bundle(&HUB.replace("provider: codex", "provider: fixture"), FLOW),
        bundle(
            HUB,
            &FLOW.replace("environment: runner", "environment: missing"),
        ),
    ] {
        let result = post(&app, &key, body).await;
        assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(result.1["code"], "invalid_configuration");
    }
    for bad in [
        bundle(&HUB.replace("kind: daemon", "kind: docker"), FLOW),
        bundle(
            &HUB.replace("provider: codex", "provider: codex\n    command: never"),
            FLOW,
        ),
        bundle(
            &HUB.replace("/workspace/payments", "/workspace/../payments"),
            FLOW,
        ),
        bundle(HUB, &FLOW.replace("on: manual.run", "on: schedule.tick")),
        bundle(
            HUB,
            &FLOW.replace(
                "prompt: Review the fixture",
                "prompt: [{include: other.md}]",
            ),
        ),
        bundle(HUB, &FLOW.replace("idle_timeout: 5m", "idle_timeout: 2h")),
        bundle(
            HUB,
            &FLOW.replace("name: deploy", "name: deploy\nname: duplicate"),
        ),
        json!({"projectSlug":"payments","files":[
            {"path":".paseo/hub.yml","content":HUB},
            {"path":".paseo/workflows/../deploy.yml","content":FLOW}
        ]}),
    ] {
        let result = post(&app, &key, bad).await;
        assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(result.1["code"], "invalid_bundle");
    }
    assert_eq!(counts(), baseline);
}

#[tokio::test]
async fn validates_project_bundle_only_against_current_organization_grants_without_writes() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("hub.sqlite");
    assert_contract(
        || Store::open(&db_path, BOOTSTRAP).unwrap(),
        || {
            rusqlite::Connection::open(&db_path)
                .unwrap()
                .query_row(COUNTS, [], |row| {
                    Ok([
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ])
                })
                .unwrap()
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_project_bundle_validation_is_scoped_and_read_only() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_contract(
        || Store::open_postgres(&dsn, BOOTSTRAP).unwrap(),
        || {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mut db = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
                        let row = db.query_one(COUNTS, &[]).unwrap();
                        std::array::from_fn(|i| row.get(i))
                    })
                    .join()
                    .unwrap()
            })
        },
    )
    .await;
}
