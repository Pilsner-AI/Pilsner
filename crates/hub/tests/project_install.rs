use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use pilsner_hub::{
    http::{AppState, router_with_project_grants},
    ingress::NativeIngress,
    project_grants::ProjectGrants,
    store::{Job, NewCredential, Store, now_ms},
};
use serde_json::{Value, json};
use std::path::Path;
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-project-install-bootstrap";
const INSTALL: &str = "/api/v1/configurations/install";
const MANUAL: &str = "/api/v1/manual-runs";
const PUBLIC_LIST: &str = "/api/v1/triggers";
const PROJECT_WORKFLOWS: &str = "x-pilsner-project-workflows";
const PROJECT: &str = "payments";
const WORKSPACE: &str = "ws_0123456789abcdef0123456789abcdef";
const HUB: &str = "name: payments\nenvironments:\n  runner:\n    kind: daemon\n    daemon: primary\n    cwd: /workspace/payments\nagents:\n  default:\n    provider: codex\n";
const FLOW: &str = "name: deploy\non: manual.run\nmax_runtime: 1h\nsteps:\n  - id: deploy\n    environment: runner\n    max_runtime: 30m\n    agent: default\n    prompt: Revision one fixture\n";

const STANDALONE: &str = "name: deploy\non:\n  manual.run: {}\nrun:\n  target: { workspace: ws_0123456789abcdef0123456789abcdef }\n  agent: { provider: codex }\n  prompt: Standalone fixture\n";

fn bundle(hub: &str, flow: &str) -> Value {
    json!({"projectSlug":PROJECT,"files":[
        {"path":".paseo/hub.yml","content":hub},
        {"path":".paseo/workflows/deploy.yml","content":flow},
    ]})
}

fn application(store: Store, grants_path: &Path, org: &str, workspace: &str) -> Router {
    std::fs::write(
        grants_path,
        json!({"version":1,"projects":[{
            "organization":org,"projectSlug":PROJECT,"environments":{
                "runner":{"daemon":"primary","cwd":"/workspace/payments",
                    "workspaceId":workspace,"providers":["codex"]},
            },
        }]})
        .to_string(),
    )
    .unwrap();
    router_with_project_grants(
        AppState {
            store,
            integration: None,
        },
        NativeIngress::default(),
        ProjectGrants::open(grants_path).unwrap(),
    )
}

async fn request(app: &Router, path: &str, key: &str, body: Option<Value>) -> (StatusCode, Value) {
    request_with_project(app, path, key, body, None).await
}

async fn standalone_catalog(app: &Router, worker: &pilsner_hub::store::NewCredential) {
    let response = app.clone().oneshot(Request::post(format!("/v1/workers/{}/launch-catalog", worker.id))
        .header(header::AUTHORIZATION, format!("Bearer {}", worker.token))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!([{"workspace":WORKSPACE,"providers":[{"id":"codex","modes":[],"models":{}}]}]).to_string())).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

async fn request_with_project(
    app: &Router,
    path: &str,
    key: &str,
    body: Option<Value>,
    project: Option<&str>,
) -> (StatusCode, Value) {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-request-id", "project-install-fixture");
    if let Some(project) = project {
        request = request.header(PROJECT_WORKFLOWS, project);
    }
    let response = app
        .clone()
        .oneshot(
            request
                .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    assert_eq!(parts.headers["x-request-id"], "project-install-fixture");
    assert_eq!(parts.headers[header::CACHE_CONTROL], "no-store");
    if !parts.status.is_success() {
        assert_eq!(
            parts.headers[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }
    (
        parts.status,
        serde_json::from_slice(&to_bytes(body, 64 * 1024).await.unwrap()).unwrap(),
    )
}

async fn project_catalog(app: &Router, key: &str, project: &str) -> (StatusCode, Value) {
    request_with_project(app, PUBLIC_LIST, key, None, Some(project)).await
}

fn install_reply(result: (StatusCode, Value), version: u64) -> Value {
    assert_eq!(result.0, StatusCode::CREATED, "{:?}", result.1);
    let id = &result.1["versionId"];
    assert!(
        id.as_str()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
    );
    assert_eq!(
        result.1,
        json!({"projectSlug":PROJECT,"versionId":id,"version":version,"active":true})
    );
    result.1
}

fn expect_error(result: (StatusCode, Value), status: StatusCode, code: &str) {
    assert_eq!(result.0, status, "{:?}", result.1);
    assert_eq!(result.1["code"], code, "{:?}", result.1);
}

fn manual(version: &Value, delivery: &str) -> Value {
    json!({"projectSlug":PROJECT,"expectedVersionId":version,"trigger":"deploy",
        "actor":"fixture-user","deliveryKey":delivery,"input":null})
}

const PROJECT_BINDING: &str = "x-pilsner-project-binding";
const AGENT_IDLE: &str = "x-pilsner-agent-idle";

async fn claim(app: &Router, worker: &NewCredential) -> Option<Job> {
    claim_with(app, worker, &[PROJECT_BINDING]).await
}

async fn claim_with(app: &Router, worker: &NewCredential, capabilities: &[&str]) -> Option<Job> {
    serde_json::from_value(claim_json(app, worker, capabilities).await).unwrap()
}

async fn claim_json(app: &Router, worker: &NewCredential, capabilities: &[&str]) -> Value {
    let mut request = Request::post(format!("/v1/workers/{}/claim", worker.id))
        .header(header::AUTHORIZATION, format!("Bearer {}", worker.token));
    for &capability in capabilities {
        request = request.header(capability, "1");
    }
    let result = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&to_bytes(result.into_body(), 128 * 1024).await.unwrap()).unwrap();
    body["job"].clone()
}

async fn report(app: &Router, worker: &NewCredential, job: &Job, status: &str) -> StatusCode {
    worker_report(
        app,
        worker,
        &job.run_id,
        json!({
            "lease_token":job.lease_token,"status":status,"session_available":false,
        }),
    )
    .await
}

async fn worker_report(
    app: &Router,
    worker: &NewCredential,
    job_id: &str,
    body: Value,
) -> StatusCode {
    app.clone()
        .oneshot(
            Request::post(format!("/v1/workers/{}/runs/{job_id}", worker.id))
                .header(header::AUTHORIZATION, format!("Bearer {}", worker.token))
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-pilsner-project-binding", "1")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn assert_project_install(open: impl Fn() -> Store, upgrade: impl FnOnce()) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("grants.json");
    let store = open();
    let suffix = uuid::Uuid::new_v4().simple();
    let org = format!("project-install-{suffix}");
    let other = format!("project-foreign-{suffix}");
    for id in [&org, &other] {
        store.create_org(id, id).unwrap();
    }
    let key = |org: &str, scope: &str| store.issue_key(org, vec![scope.into()]).unwrap().token;
    let configure = key(&org, "configure");
    let installer = key(&org, "configuration:install");
    let validator = key(&org, "configuration:validate");
    let dispatch = key(&org, "dispatch");
    let foreign_configure = key(&other, "configure");
    let foreign_dispatch = key(&other, "dispatch");
    let app = application(store.clone(), &path, &org, WORKSPACE);
    let peer = application(open(), &path, &org, WORKSPACE);

    let content = bundle(HUB, FLOW);
    assert_eq!(
        request(&app, INSTALL, &validator, Some(content.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&app, INSTALL, &dispatch, Some(content.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&app, INSTALL, &foreign_configure, Some(content.clone()))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    expect_error(
        request(
            &app,
            INSTALL,
            &configure,
            Some(bundle(
                &HUB.replace("/workspace/payments", "/workspace/ungranted"),
                FLOW,
            )),
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_configuration",
    );
    let (a, b) = tokio::join!(
        request(&app, INSTALL, &configure, Some(content.clone())),
        request(&peer, INSTALL, &installer, Some(content))
    );
    let first = install_reply(a, 1);
    assert_eq!(install_reply(b, 1), first);
    assert_eq!(
        request(&app, PUBLIC_LIST, &configure, None).await,
        (StatusCode::OK, json!({"triggers":[]}))
    );

    let correct = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let wrong_daemon = store
        .enroll(&org, "unrelated", [WORKSPACE.into()].into())
        .unwrap();
    let wrong_workspace = store
        .enroll(
            &org,
            "wrong-workspace",
            ["ws_fedcba9876543210fedcba9876543210".into()].into(),
        )
        .unwrap();
    for worker in [&wrong_daemon, &wrong_workspace] {
        assert!(claim(&app, worker).await.is_none());
    }
    // A poll from a legacy connector is not proof it checks a project binding.
    assert!(
        store
            .claim(&correct.id, &correct.token, now_ms())
            .unwrap()
            .is_none()
    );
    expect_error(
        request(
            &app,
            MANUAL,
            &dispatch,
            Some(manual(&first["versionId"], "before-heartbeat")),
        )
        .await,
        StatusCode::CONFLICT,
        "daemon_offline",
    );
    assert!(claim(&app, &correct).await.is_none());

    let input = manual(&first["versionId"], "delivery-one");
    assert_eq!(
        request(&app, MANUAL, &configure, Some(input.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    expect_error(
        request(&app, MANUAL, &foreign_dispatch, Some(input.clone())).await,
        StatusCode::NOT_FOUND,
        "project_not_found",
    );
    let (a, b) = tokio::join!(
        request(&app, MANUAL, &dispatch, Some(input.clone())),
        request(&peer, MANUAL, &dispatch, Some(input.clone()))
    );
    assert_eq!(a.0, StatusCode::OK, "{:?}", a.1);
    assert_eq!(a, b);
    let outcome = a.1;
    for field in ["triggerRunId", "providerEventReceiptId"] {
        assert!(
            outcome[field]
                .as_str()
                .is_some_and(|value| uuid::Uuid::parse_str(value).is_ok())
        );
    }
    assert_eq!(outcome["deliveryKey"], "delivery-one");
    assert_eq!(outcome["configuredTriggerName"], "deploy");
    upgrade();
    let recovered = application(open(), &path, &org, WORKSPACE);
    assert_eq!(
        request(&recovered, MANUAL, &dispatch, Some(input.clone())).await,
        (StatusCode::OK, outcome.clone())
    );

    let controlled =
        format!("{HUB}    model: vendor/review\n    mode: review\n    thinkingOptionId: high\n");
    let revised_flow = FLOW.replace("Revision one", "Revision two").replace(
        "    max_runtime: 30m\n",
        "    max_runtime: 30m\n    idle_timeout: 10m\n",
    );
    let revised = bundle(&controlled, &revised_flow);
    let second = install_reply(
        request(&peer, INSTALL, &configure, Some(revised.clone())).await,
        2,
    );
    assert_ne!(second["versionId"], first["versionId"]);
    let reopened = application(open(), &path, &org, WORKSPACE);
    assert_eq!(
        install_reply(
            request(&reopened, INSTALL, &configure, Some(revised)).await,
            2
        ),
        second
    );
    expect_error(
        request(
            &reopened,
            MANUAL,
            &dispatch,
            Some(manual(&first["versionId"], "stale-delivery")),
        )
        .await,
        StatusCode::CONFLICT,
        "configuration_changed",
    );
    let mut different = input.clone();
    different["input"] = json!("different");
    expect_error(
        request(&reopened, MANUAL, &dispatch, Some(different)).await,
        StatusCode::CONFLICT,
        "dispatch_conflict",
    );
    let retry = request(&reopened, MANUAL, &dispatch, Some(input.clone())).await;
    assert_eq!(retry, (StatusCode::OK, outcome.clone()));

    let second_run = request(
        &reopened,
        MANUAL,
        &dispatch,
        Some(manual(&second["versionId"], "delivery-two")),
    )
    .await;
    assert_eq!(second_run.0, StatusCode::OK, "{:?}", second_run.1);
    assert_ne!(second_run.1["triggerRunId"], outcome["triggerRunId"]);

    for worker in [&wrong_daemon, &wrong_workspace] {
        assert!(claim(&app, worker).await.is_none());
    }
    // A legacy connector does not enforce the operator's cwd binding.
    assert!(
        store
            .claim(&correct.id, &correct.token, now_ms())
            .unwrap()
            .is_none()
    );
    for (payload, prompt) in [
        (&outcome, "Revision one fixture"),
        (&second_run.1, "Revision two fixture"),
    ] {
        let updated = payload == &second_run.1;
        let job = if updated {
            // Each header is required for this project job; neither legacy form can take it.
            for capabilities in [&[][..], &[PROJECT_BINDING][..], &[AGENT_IDLE][..]] {
                assert!(
                    claim_with(&reopened, &correct, capabilities)
                        .await
                        .is_none()
                );
            }
            claim_with(&reopened, &correct, &[PROJECT_BINDING, AGENT_IDLE]).await
        } else {
            claim(&reopened, &correct).await
        }
        .unwrap();
        assert_eq!(job.idle_timeout_ms, updated.then_some(600_000));
        assert_eq!(job.expected_cwd.as_deref(), Some("/workspace/payments"));
        assert_eq!(job.run_id, payload["triggerRunId"]);
        assert_eq!(job.workspace, WORKSPACE);
        assert_eq!(job.agent.provider, "codex");
        assert_eq!(
            job.agent.model.as_deref(),
            updated.then_some("vendor/review")
        );
        assert_eq!(job.agent.mode.as_deref(), updated.then_some("review"));
        assert_eq!(
            job.agent.thinking_option_id.as_deref(),
            updated.then_some("high")
        );
        assert!(job.prompt.contains(prompt));
        assert_eq!(
            report(&reopened, &correct, &job, "succeeded").await,
            StatusCode::NO_CONTENT
        );
    }
    assert!(
        store
            .claim(&correct.id, &correct.token, now_ms())
            .unwrap()
            .is_none()
    );
    let changed_grants = application(open(), &path, &org, "ws_fedcba9876543210fedcba9876543210");
    for body in [input.clone(), manual(&second["versionId"], "changed-grant")] {
        expect_error(
            request(&changed_grants, MANUAL, &dispatch, Some(body)).await,
            StatusCode::FORBIDDEN,
            "project_grant_changed",
        );
    }
    let replay = request(&reopened, MANUAL, &dispatch, Some(input.clone())).await;
    assert_eq!(replay.0, StatusCode::OK);
    assert_eq!(replay.1["triggerRunId"], outcome["triggerRunId"]);
    assert_eq!(
        replay.1["providerEventReceiptId"],
        outcome["providerEventReceiptId"]
    );
    assert_eq!(replay.1["workflowStatus"], "succeeded");

    expect_error(
        request(
            &reopened,
            MANUAL,
            &dispatch,
            Some(manual(&second["versionId"], "legacy-poll")),
        )
        .await,
        StatusCode::CONFLICT,
        "daemon_offline",
    );
    assert!(claim(&reopened, &correct).await.is_none());

    // A queued job is still subject to the operator grant at pickup.
    let queued = request(
        &reopened,
        MANUAL,
        &dispatch,
        Some(manual(&second["versionId"], "revoked-before-claim")),
    )
    .await;
    assert_eq!(queued.0, StatusCode::OK);
    let capabilities = &[PROJECT_BINDING, AGENT_IDLE];
    assert!(
        claim_with(&changed_grants, &correct, capabilities)
            .await
            .is_none()
    );
    assert!(
        claim_with(&reopened, &correct, capabilities)
            .await
            .is_none()
    );
    let interrupted = request(
        &reopened,
        MANUAL,
        &dispatch,
        Some(manual(&second["versionId"], "revoked-before-claim")),
    )
    .await;
    assert_eq!(interrupted.1["triggerRunId"], queued.1["triggerRunId"]);
    assert_eq!(interrupted.1["workflowStatus"], "failed");

    // A running lease cannot renew or complete after its installed authority changes.
    for (delivery, denied_status) in [
        ("revoked-during-renewal", "running"),
        ("revoked-before-completion", "succeeded"),
    ] {
        let input = manual(&second["versionId"], delivery);
        let dispatched = request(&reopened, MANUAL, &dispatch, Some(input.clone())).await;
        assert_eq!(dispatched.0, StatusCode::OK);
        let job = claim_with(&reopened, &correct, capabilities).await.unwrap();
        assert_eq!(job.run_id, dispatched.1["triggerRunId"]);
        assert_eq!(
            report(&reopened, &correct, &job, "running").await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            report(&changed_grants, &correct, &job, denied_status).await,
            StatusCode::FORBIDDEN
        );
        let replay = request(&reopened, MANUAL, &dispatch, Some(input)).await;
        assert_eq!(replay.0, StatusCode::OK);
        assert_eq!(replay.1["triggerRunId"], job.run_id);
        assert_eq!(replay.1["workflowStatus"], "failed");
        assert_eq!(
            report(&reopened, &correct, &job, "succeeded").await,
            StatusCode::CONFLICT
        );
    }

    // Internal execution keys must never be callable as standalone triggers.
    let direct = store.ingest(
        &org,
        Some("project:payments"),
        "private-route",
        pilsner_hub::model::Event::manual(
            Some("fixture-user".into()),
            String::new(),
            Default::default(),
        ),
    );
    assert!(matches!(direct, Err(pilsner_hub::store::Fault::NotFound)));
    let broadcast = store
        .ingest(
            &org,
            None,
            "all-rules",
            pilsner_hub::model::Event::manual(
                Some("fixture-user".into()),
                String::new(),
                Default::default(),
            ),
        )
        .unwrap();
    assert!(broadcast.run_ids.is_empty());

    // An organization trigger of the same name wins over the project revision.
    standalone_catalog(&reopened, &correct).await;
    let installed = request(
        &reopened,
        "/api/v1/triggers/install",
        &configure,
        Some(json!({"yaml":STANDALONE})),
    )
    .await;
    assert_eq!(installed.0, StatusCode::CREATED, "{:?}", installed.1);
    let mut unguarded = input.clone();
    unguarded
        .as_object_mut()
        .unwrap()
        .remove("expectedVersionId");
    for original in [input, unguarded.clone()] {
        assert_eq!(
            request(&reopened, MANUAL, &dispatch, Some(original.clone())).await,
            replay
        );
        expect_error(
            request(&changed_grants, MANUAL, &dispatch, Some(original)).await,
            StatusCode::FORBIDDEN,
            "project_grant_changed",
        );
    }
    expect_error(
        request(
            &reopened,
            MANUAL,
            &foreign_dispatch,
            Some(unguarded.clone()),
        )
        .await,
        StatusCode::NOT_FOUND,
        "project_not_found",
    );
    let mut wrong_version = unguarded.clone();
    wrong_version["expectedVersionId"] = second["versionId"].clone();
    expect_error(
        request(&reopened, MANUAL, &dispatch, Some(wrong_version)).await,
        StatusCode::CONFLICT,
        "configuration_changed",
    );
    let mut changed_input = unguarded;
    changed_input["input"] = json!("different");
    expect_error(
        request(&reopened, MANUAL, &dispatch, Some(changed_input)).await,
        StatusCode::CONFLICT,
        "dispatch_conflict",
    );
    assert!(claim(&reopened, &correct).await.is_none());

    let listed = request(&reopened, PUBLIC_LIST, &configure, None).await;
    assert_eq!(listed.0, StatusCode::OK);
    let entries = listed.1["triggers"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["name"], "deploy");
    assert_eq!(entries[0]["yaml"], STANDALONE);
    expect_error(
        request(
            &reopened,
            MANUAL,
            &dispatch,
            Some(manual(&second["versionId"], "shadowed-project")),
        )
        .await,
        StatusCode::CONFLICT,
        "configuration_changed",
    );
    let standalone_run = request(
        &reopened,
        MANUAL,
        &dispatch,
        Some(manual(&installed.1["revisionId"], "standalone-precedence")),
    )
    .await;
    assert_eq!(standalone_run.0, StatusCode::OK, "{:?}", standalone_run.1);
    let claiming = open();
    let claiming_app = application(claiming.clone(), &path, &org, WORKSPACE);
    standalone_catalog(&claiming_app, &correct).await;
    let job = claiming
        .claim(&correct.id, &correct.token, now_ms())
        .unwrap()
        .unwrap();
    assert_eq!(job.run_id, standalone_run.1["triggerRunId"]);
    assert!(job.prompt.contains("Standalone fixture"));
    assert_eq!(job.idle_timeout_ms, None);
}

const DELIVERY_COUNTS: &str = "SELECT
    (SELECT COUNT(*) FROM receipts WHERE org=$1),
    (SELECT COUNT(*) FROM runs WHERE org=$1)";

async fn assert_project_inputs(open: impl Fn() -> Store, counts: impl Fn(&str) -> (i64, i64)) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("inputs-grants.json");
    let org = format!("project-inputs-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let key = |scope: &str| store.issue_key(&org, vec![scope.into()]).unwrap().token;
    let installer = key("configuration:install");
    let validator = key("configuration:validate");
    let configure = key("configure");
    let dispatcher = key("runs:dispatch");
    let worker = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let app = application(store.clone(), &path, &org, WORKSPACE);
    let flow = r#"
name: deploy
on: manual.run
inputs:
  stage: {type: string, required: true, choices: [test, production]}
  count: {type: number, default: 2, choices: [2, 4]}
  dry: {type: boolean, required: true}
steps:
  - id: deploy
    environment: runner
    agent: default
    prompt: 'stage=${{ paseo.inputs.stage }} count=${{ paseo.inputs.count }} dry=${{ paseo.inputs.dry }}'
"#;
    let installed = install_reply(
        request(&app, INSTALL, &installer, Some(bundle(HUB, flow))).await,
        1,
    );
    let workflows = json!([{
        "name":"deploy",
        "revisionId":installed["versionId"],
        "inputs":{
            "stage":{"type":"string","required":true,"choices":["test","production"]},
            "count":{"type":"number","required":false,"default":2,"choices":[2,4]},
            "dry":{"type":"boolean","required":true}
        }
    }]);
    let catalog = (
        StatusCode::OK,
        json!({"triggers":[],"projectWorkflows":workflows}),
    );
    assert_eq!(project_catalog(&app, &validator, PROJECT).await, catalog);
    assert_eq!(project_catalog(&app, &configure, PROJECT).await, catalog);
    expect_error(
        project_catalog(&app, &validator, "bad/name").await,
        StatusCode::BAD_REQUEST,
        "invalid_request",
    );
    assert_eq!(
        request(&app, PUBLIC_LIST, &validator, None).await,
        (StatusCode::OK, json!({"triggers":[]}))
    );
    for key in [&installer, &dispatcher] {
        assert_eq!(
            project_catalog(&app, key, PROJECT).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let empty_catalog = (StatusCode::OK, json!({"triggers":[],"projectWorkflows":[]}));
    assert_eq!(
        project_catalog(&app, &validator, "unknown").await,
        empty_catalog
    );
    let ungranted = application(
        store.clone(),
        &temp.path().join("ungranted.json"),
        "other",
        WORKSPACE,
    );
    assert_eq!(
        project_catalog(&ungranted, &validator, PROJECT).await,
        empty_catalog
    );
    drop(ungranted);
    assert!(claim(&app, &worker).await.is_none());
    let baseline = counts(&org);
    let mut delivery = manual(&installed["versionId"], "corrected-typed-delivery");
    for invalid in [
        json!({"stage":"test","dry":true,"unknown":"value"}),
        json!({"stage":"test","dry":"true"}),
        json!({"stage":"test","count":"4","dry":true}),
        json!({"stage":"unlisted","dry":true}),
        json!({"stage":"test","count":3,"dry":true}),
        json!({"dry":true}),
    ] {
        delivery["input"] = invalid;
        expect_error(
            request(&app, MANUAL, &dispatcher, Some(delivery.clone())).await,
            StatusCode::BAD_REQUEST,
            "invalid_input",
        );
        assert_eq!(counts(&org), baseline);
    }
    delivery["input"] = json!({"stage":"test","dry":true});
    let accepted = request(&app, MANUAL, &dispatcher, Some(delivery.clone())).await;
    assert_eq!(accepted.0, StatusCode::OK, "{:?}", accepted.1);
    let once = (baseline.0 + 1, baseline.1 + 1);
    assert_eq!(counts(&org), once);
    drop(app);
    drop(store);

    let reopened = application(open(), &path, &org, WORKSPACE);
    assert_eq!(
        project_catalog(&reopened, &validator, PROJECT).await,
        catalog
    );
    assert_eq!(
        request(&reopened, MANUAL, &dispatcher, Some(delivery.clone())).await,
        accepted
    );
    let job = claim(&reopened, &worker).await.unwrap();
    assert_eq!(job.run_id, accepted.1["triggerRunId"]);
    assert_eq!(job.prompt, "stage=test count=2 dry=true");
    assert_eq!(
        report(&reopened, &worker, &job, "succeeded").await,
        StatusCode::NO_CONTENT
    );

    let replay = request(&reopened, MANUAL, &dispatcher, Some(delivery)).await;
    let mut finished = accepted;
    finished.1["workflowStatus"] = json!("succeeded");
    assert_eq!(replay, finished);
    assert!(claim(&reopened, &worker).await.is_none());
    assert_eq!(counts(&org), once);

    let mut revised_bundle = bundle(HUB, &flow.replace("production", "preview"));
    revised_bundle["files"].as_array_mut().unwrap().push(json!({
        "path":".paseo/workflows/verify.yml",
        "content":FLOW.replacen("name: deploy", "name: verify", 1)
    }));
    let revised = install_reply(
        request(&reopened, INSTALL, &installer, Some(revised_bundle)).await,
        2,
    );
    assert_ne!(revised["versionId"], installed["versionId"]);
    let mut deploy = workflows[0].clone();
    deploy["revisionId"] = revised["versionId"].clone();
    deploy["inputs"]["stage"]["choices"] = json!(["test", "preview"]);
    let verify = json!({"name":"verify","revisionId":revised["versionId"],"inputs":{}});
    assert_eq!(
        project_catalog(&reopened, &validator, PROJECT).await,
        (
            StatusCode::OK,
            json!({"triggers":[],"projectWorkflows":[deploy,verify]})
        )
    );

    standalone_catalog(&reopened, &worker).await;
    let standalone = request(
        &reopened,
        "/api/v1/triggers/install",
        &configure,
        Some(json!({"yaml":STANDALONE})),
    )
    .await;
    assert_eq!(standalone.0, StatusCode::CREATED, "{:?}", standalone.1);
    let listed = request(&reopened, PUBLIC_LIST, &validator, None).await;
    assert_eq!(listed.0, StatusCode::OK);
    assert_eq!(listed.1["triggers"][0]["name"], "deploy");
    assert_eq!(
        project_catalog(&reopened, &validator, PROJECT).await,
        (
            StatusCode::OK,
            json!({"triggers":listed.1["triggers"],"projectWorkflows":[verify]})
        )
    );
    assert_eq!(
        request_with_project(
            &reopened,
            "/api/v1/triggers?after=deploy",
            &validator,
            None,
            Some(PROJECT)
        )
        .await,
        (StatusCode::OK, json!({"triggers":[]}))
    );
}

#[tokio::test]
async fn sqlite_project_inputs_reject_without_creating_deliveries() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project-inputs.sqlite");
    assert_project_inputs(
        || Store::open(&path, BOOTSTRAP).unwrap(),
        |org| {
            rusqlite::Connection::open(&path)
                .unwrap()
                .query_row(DELIVERY_COUNTS, [org], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_project_inputs_reject_without_creating_deliveries() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_project_inputs(
        || Store::open_postgres(&dsn, BOOTSTRAP).unwrap(),
        |org| {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mut db = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
                        let row = db.query_one(DELIVERY_COUNTS, &[&org]).unwrap();
                        (row.get(0), row.get(1))
                    })
                    .join()
                    .unwrap()
            })
        },
    )
    .await;
}

const ROUTED_HUB: &str = r#"
name: payments
environments:
  runner: {kind: daemon, daemon: primary, cwd: /workspace/payments}
  archive: {kind: daemon, daemon: secondary, cwd: /workspace/archive}
agents:
  default: {provider: codex, model: fixture-v1}
  reviewer: {provider: claude, mode: review, thinkingOptionId: low}
"#;

const ROUTED_FLOW: &str = r#"
name: deploy
on: manual.run
inputs:
  target: {type: string, required: true, choices: [runner, archive]}
  agent: {type: string, default: default, choices: [default, reviewer]}
steps:
  - id: deploy
    environment: ${{ paseo.inputs.target }}
    agent: ${{ paseo.inputs.agent }}
    prompt: 'target=${{ paseo.inputs.target }} agent=${{ paseo.inputs.agent }}'
"#;

async fn assert_project_routing(open: impl Fn() -> Store) {
    const ARCHIVE: &str = "ws_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const VALIDATE: &str = "/api/v1/configurations/validate";
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("route-grants.json");
    let org = format!("project-routes-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    // Both workers can claim on either workspace; the selected daemon still controls placement.
    let primary = store
        .enroll(&org, "primary", [WORKSPACE.into(), ARCHIVE.into()].into())
        .unwrap();
    let secondary = store
        .enroll(&org, "secondary", [WORKSPACE.into(), ARCHIVE.into()].into())
        .unwrap();
    let service = |store, providers: Value| {
        std::fs::write(
            &path,
            json!({"version":1,"projects":[{
                "organization":org,"projectSlug":PROJECT,"environments":{
                    "runner":{"daemon":"primary","cwd":"/workspace/payments",
                        "workspaceId":WORKSPACE,"providers":["codex","claude"]},
                    "archive":{"daemon":"secondary","cwd":"/workspace/archive",
                        "workspaceId":ARCHIVE,"providers":providers},
                },
            }]})
            .to_string(),
        )
        .unwrap();
        router_with_project_grants(
            AppState {
                store,
                integration: None,
            },
            NativeIngress::default(),
            ProjectGrants::open(&path).unwrap(),
        )
    };
    let app = service(store.clone(), json!(["codex", "claude"]));
    let narrowed = service(store.clone(), json!(["codex"]));

    let routed = bundle(ROUTED_HUB, ROUTED_FLOW);
    assert_eq!(
        request(&app, VALIDATE, &configure, Some(routed.clone()))
            .await
            .0,
        StatusCode::OK
    );
    for candidate in [
        ROUTED_FLOW.replace("[runner, archive]", "[runner, unknown]"),
        ROUTED_FLOW.replace("[default, reviewer]", "[default, unknown]"),
        ROUTED_FLOW.replace(", choices: [default, reviewer]", ""),
        ROUTED_FLOW.replace("required: true, ", ""),
        ROUTED_FLOW.replace("paseo.inputs.agent }}", "paseo.inputs.agent + }}"),
    ] {
        for path in [VALIDATE, INSTALL] {
            assert_eq!(
                request(&app, path, &configure, Some(bundle(ROUTED_HUB, &candidate)))
                    .await
                    .0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
    }
    for path in [VALIDATE, INSTALL] {
        expect_error(
            request(&narrowed, path, &configure, Some(routed.clone())).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_configuration",
        );
    }
    let first = install_reply(
        request(&app, INSTALL, &configure, Some(routed.clone())).await,
        1,
    );
    assert_eq!(
        install_reply(request(&app, INSTALL, &configure, Some(routed)).await, 1),
        first
    );
    let listed = project_catalog(&app, &configure, PROJECT).await;
    assert_eq!(
        listed.1["projectWorkflows"][0]["inputs"]["target"]["choices"],
        json!(["runner", "archive"])
    );
    assert_eq!(
        listed.1["projectWorkflows"][0]["revisionId"],
        first["versionId"]
    );
    assert_eq!(
        project_catalog(&narrowed, &configure, PROJECT).await.1["projectWorkflows"],
        json!([])
    );

    assert!(claim(&app, &primary).await.is_none());
    let mut archive = manual(&first["versionId"], "archive-destination");
    for invalid in [
        json!({"target":"archive","agent":"claude"}),
        json!({"target":"not-a-workspace"}),
        json!({"target":false}),
        json!({"agent":"default"}),
        json!("target=archive target=runner"),
    ] {
        archive["input"] = invalid;
        expect_error(
            request(&app, MANUAL, &dispatch, Some(archive.clone())).await,
            StatusCode::BAD_REQUEST,
            "invalid_input",
        );
    }
    archive["input"] = json!({"target":"archive","agent":"reviewer"});
    expect_error(
        request(&narrowed, MANUAL, &dispatch, Some(archive.clone())).await,
        StatusCode::FORBIDDEN,
        "project_grant_changed",
    );
    expect_error(
        request(&app, MANUAL, &dispatch, Some(archive.clone())).await,
        StatusCode::CONFLICT,
        "daemon_offline",
    );
    assert!(claim(&app, &secondary).await.is_none());
    let archived = request(&app, MANUAL, &dispatch, Some(archive.clone())).await;
    assert_eq!(archived.0, StatusCode::OK, "{:?}", archived.1);
    let mut legacy_guard = manual(&first["versionId"], "old-version");
    legacy_guard["input"] = json!("target=runner");
    let old_run = request(&app, MANUAL, &dispatch, Some(legacy_guard.clone())).await;
    assert_eq!(old_run.0, StatusCode::OK, "{:?}", old_run.1);
    let second = install_reply(
        request(
            &app,
            INSTALL,
            &configure,
            Some(bundle(
                &ROUTED_HUB.replace("fixture-v1", "fixture-v2"),
                ROUTED_FLOW,
            )),
        )
        .await,
        2,
    );
    drop(app);
    drop(store);
    let app = service(open(), json!(["codex", "claude"]));
    let narrowed = service(open(), json!(["codex"]));
    let mut revoked_route = manual(&second["versionId"], "revoked-route");
    revoked_route["input"] = archive["input"].clone();
    expect_error(
        request(&narrowed, MANUAL, &dispatch, Some(revoked_route)).await,
        StatusCode::FORBIDDEN,
        "project_grant_changed",
    );
    let mut changed = archive.clone();
    changed["input"]["target"] = json!("runner");
    expect_error(
        request(&app, MANUAL, &dispatch, Some(changed)).await,
        StatusCode::CONFLICT,
        "dispatch_conflict",
    );
    let mut changed = archive.clone();
    changed["expectedVersionId"] = second["versionId"].clone();
    expect_error(
        request(&app, MANUAL, &dispatch, Some(changed)).await,
        StatusCode::CONFLICT,
        "configuration_changed",
    );
    expect_error(
        request(&narrowed, MANUAL, &dispatch, Some(archive.clone())).await,
        StatusCode::FORBIDDEN,
        "project_grant_changed",
    );
    assert_eq!(
        request(&app, MANUAL, &dispatch, Some(archive.clone())).await,
        archived
    );
    let job = claim(&app, &primary).await.unwrap();
    assert_eq!(job.run_id, old_run.1["triggerRunId"]);
    assert_eq!(job.workspace, WORKSPACE);
    assert_eq!(job.agent.model.as_deref(), Some("fixture-v1"));
    assert_eq!(job.prompt, "target=runner agent=default");
    assert_eq!(
        report(&app, &primary, &job, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    assert!(claim(&app, &primary).await.is_none());

    let job = claim(&app, &secondary).await.unwrap();
    assert_eq!(job.run_id, archived.1["triggerRunId"]);
    assert_eq!(job.workspace, ARCHIVE);
    assert_eq!(job.expected_cwd.as_deref(), Some("/workspace/archive"));
    assert_eq!(job.agent.provider, "claude");
    assert_eq!(job.agent.mode.as_deref(), Some("review"));
    assert_eq!(job.agent.thinking_option_id.as_deref(), Some("low"));
    assert_eq!(job.prompt, "target=archive agent=reviewer");
    assert_eq!(
        report(&narrowed, &secondary, &job, "running").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&app, MANUAL, &dispatch, Some(archive)).await.1["workflowStatus"],
        "failed"
    );

    legacy_guard["deliveryKey"] = json!("new-version");
    expect_error(
        request(&app, MANUAL, &dispatch, Some(legacy_guard.clone())).await,
        StatusCode::CONFLICT,
        "configuration_changed",
    );
    legacy_guard["expectedVersionId"] = second["versionId"].clone();
    let next = request(&narrowed, MANUAL, &dispatch, Some(legacy_guard)).await;
    assert_eq!(next.0, StatusCode::OK, "{:?}", next.1);
    let job = claim(&narrowed, &primary).await.unwrap();
    assert_eq!(job.run_id, next.1["triggerRunId"]);
    assert_eq!(job.agent.model.as_deref(), Some("fixture-v2"));
    assert!(claim(&app, &secondary).await.is_none());
}

#[tokio::test]
async fn sqlite_project_routes_pin_destination_and_recheck_its_grant() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project-routing.sqlite");
    assert_project_routing(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

async fn assert_composed_project_routing(open: impl Fn() -> Store) {
    const VALIDATE: &str = "/api/v1/configurations/validate";
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("grants.json");
    let store = open();
    let org = format!("composed-routes-{}", uuid::Uuid::new_v4().simple());
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let worker = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let names = [
        "env-prod-east",
        "env-prod-west",
        "env-test-east",
        "env-test-west",
    ];
    let mut hub = "name: payments\nenvironments:\n".to_owned();
    for name in names {
        hub.push_str(&format!(
            "  {name}: {{kind: daemon, daemon: primary, cwd: /workspace/{name}}}\n"
        ));
    }
    hub.push_str("agents:\n  agent-prod-prod: {provider: codex, model: prod-model}\n  agent-test-test: {provider: claude, model: test-model}\n");
    let router = |store, revoked: bool| {
        let environments: serde_json::Map<String, Value> = names
            .into_iter()
            .map(|name| {
                let provider =
                    if name.starts_with("env-prod") || (revoked && name == "env-test-west") {
                        "codex"
                    } else {
                        "claude"
                    };
                (
                    name.into(),
                    json!({"daemon":"primary","cwd":format!("/workspace/{name}"),
                                 "workspaceId":WORKSPACE,"providers":[provider]}),
                )
            })
            .collect();
        std::fs::write(
            &path,
            json!({"version":1,"projects":[{
                "organization":org,"projectSlug":PROJECT,"environments":environments,
            }]})
            .to_string(),
        )
        .unwrap();
        router_with_project_grants(
            AppState {
                store,
                integration: None,
            },
            NativeIngress::default(),
            ProjectGrants::open(&path).unwrap(),
        )
    };
    let app = router(store.clone(), false);
    let narrowed = router(store.clone(), true);
    let flow = r#"
name: deploy
on: manual.run
inputs:
  stage: {type: string, required: true, choices: [prod, test]}
  region: {type: string, default: west, choices: [east, west]}
steps:
  - id: deploy
    environment: 'env-${{ paseo.inputs.stage }}-${{ paseo.inputs.region }}'
    agent: 'agent-${{ paseo.inputs.stage }}-${{ pilsner.inputs.stage }}'
    prompt: '${{ paseo.inputs.stage }} in ${{ paseo.inputs.region }}'
"#;
    let configuration = bundle(&hub, flow);
    for route in [VALIDATE, INSTALL] {
        expect_error(
            request(&narrowed, route, &configure, Some(configuration.clone())).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_configuration",
        );
        for invalid in [
            flow.replace("[east, west]", "[east, west, unknown]"),
            flow.replace("default: west, ", ""),
            flow.replace(", choices: [east, west]", ""),
            flow.replacen(
                "paseo.inputs.region }}",
                "paseo.inputs.region + suffix }}",
                1,
            ),
            flow.replacen("paseo.inputs.region }}", "paseo.inputs.not_declared }}", 1),
        ] {
            let result = request(&app, route, &configure, Some(bundle(&hub, &invalid))).await;
            assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY, "{:?}", result.1);
        }
    }
    let revision = install_reply(
        request(&app, INSTALL, &configure, Some(configuration.clone())).await,
        1,
    );
    assert_eq!(
        install_reply(
            request(&app, INSTALL, &configure, Some(configuration)).await,
            1
        ),
        revision
    );
    assert_eq!(
        project_catalog(&app, &configure, PROJECT).await.1["projectWorkflows"][0]["revisionId"],
        revision["versionId"]
    );
    assert_eq!(
        project_catalog(&narrowed, &configure, PROJECT).await.1["projectWorkflows"],
        json!([])
    );
    assert!(claim(&app, &worker).await.is_none());

    let mut run = manual(&revision["versionId"], "composed");
    run["input"] = json!({"stage":"test","region":"unapproved"});
    expect_error(
        request(&app, MANUAL, &dispatch, Some(run.clone())).await,
        StatusCode::BAD_REQUEST,
        "invalid_input",
    );
    run["input"] = json!({"stage":"test"});
    let accepted = request(&app, MANUAL, &dispatch, Some(run.clone())).await;
    assert_eq!(accepted.0, StatusCode::OK, "{:?}", accepted.1);
    drop(app);
    drop(store);
    let narrowed = router(open(), true);
    let app = router(open(), false);
    expect_error(
        request(&narrowed, MANUAL, &dispatch, Some(run.clone())).await,
        StatusCode::FORBIDDEN,
        "project_grant_changed",
    );
    let mut changed = run.clone();
    changed["input"] = json!({"stage":"prod"});
    expect_error(
        request(&app, MANUAL, &dispatch, Some(changed)).await,
        StatusCode::CONFLICT,
        "dispatch_conflict",
    );
    assert_eq!(request(&app, MANUAL, &dispatch, Some(run)).await, accepted);
    let job = claim(&app, &worker).await.unwrap();
    assert_eq!(job.run_id, accepted.1["triggerRunId"]);
    assert_eq!(
        job.expected_cwd.as_deref(),
        Some("/workspace/env-test-west")
    );
    assert_eq!(job.agent.model.as_deref(), Some("test-model"));
    assert_eq!(job.prompt, "test in west");
    assert_eq!(
        report(&narrowed, &worker, &job, "running").await,
        StatusCode::FORBIDDEN
    );
    assert!(claim(&app, &worker).await.is_none());
}

#[tokio::test]
async fn sqlite_project_composed_routes_validate_exact_pairs_and_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("composed-routes.sqlite");
    assert_composed_project_routing(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_project_composed_routes_validate_exact_pairs_and_replay() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_composed_project_routing(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

const SEQUENCE_FLOW: &str = r#"
name: deploy
on: manual.run
inputs:
  stage: {type: string, required: true, choices: [test, prod]}
steps:
  - id: prepare
    environment: runner
    agent: default
    prompt: 'prepare ${{ paseo.inputs.stage }}'
  - id: review
    environment: archive
    agent: reviewer
    prompt: 'review ${{ paseo.inputs.stage }}'
"#;

fn same_sequence_receipt(actual: &Value, initial: &Value) {
    for key in [
        "triggerRunId",
        "providerEventReceiptId",
        "configuredTriggerName",
    ] {
        assert_eq!(actual[key], initial[key]);
    }
}

async fn assert_manual_sequence(open: impl Fn() -> Store, counts: impl Fn(&str) -> (i64, i64)) {
    const ARCHIVE: &str = "ws_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let temp = tempfile::tempdir().unwrap();
    let org = format!("project-sequence-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let primary = store
        .enroll(&org, "primary", [WORKSPACE.into(), ARCHIVE.into()].into())
        .unwrap();
    let secondary = store
        .enroll(&org, "secondary", [WORKSPACE.into(), ARCHIVE.into()].into())
        .unwrap();
    let app = |store, allowed: bool| {
        let path = temp.path().join(if allowed {
            "grants.json"
        } else {
            "limited.json"
        });
        std::fs::write(&path, json!({"version":1,"projects":[{
            "organization":org,"projectSlug":PROJECT,"environments":{
                "runner":{"daemon":"primary","cwd":"/workspace/payments","workspaceId":WORKSPACE,"providers":["codex"]},
                "archive":{"daemon":"secondary","cwd":"/workspace/archive","workspaceId":ARCHIVE,
                    "providers":[if allowed {"claude"} else {"codex"}]},
            },
        }]}).to_string()).unwrap();
        router_with_project_grants(
            AppState {
                store,
                integration: None,
            },
            NativeIngress::default(),
            ProjectGrants::open(&path).unwrap(),
        )
    };
    let hub = app(store.clone(), true);
    let denied = app(store.clone(), false);
    let initial_counts = counts(&org);
    for invalid in [
        SEQUENCE_FLOW.replace("id: review", "id: prepare"),
        SEQUENCE_FLOW.replace(
            "- id: review\n    environment: archive",
            "- environment: archive",
        ),
        SEQUENCE_FLOW.replace("environment: archive", "environment: missing"),
    ] {
        assert_eq!(
            request(
                &hub,
                INSTALL,
                &configure,
                Some(bundle(ROUTED_HUB, &invalid)),
            )
            .await
            .0,
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    let revision = install_reply(
        request(
            &hub,
            INSTALL,
            &configure,
            Some(bundle(ROUTED_HUB, SEQUENCE_FLOW)),
        )
        .await,
        1,
    );
    assert!(claim(&hub, &primary).await.is_none());
    assert!(claim(&hub, &secondary).await.is_none());
    let mut delivery = manual(&revision["versionId"], "sequence");
    delivery["input"] = json!({"stage":"test"});
    expect_error(
        request(&denied, MANUAL, &dispatch, Some(delivery.clone())).await,
        StatusCode::FORBIDDEN,
        "project_grant_changed",
    );
    assert_eq!(counts(&org), initial_counts);

    let accepted = request(&hub, MANUAL, &dispatch, Some(delivery.clone())).await;
    assert_eq!(accepted.0, StatusCode::OK, "{:?}", accepted.1);
    assert_eq!(counts(&org).0, initial_counts.0 + 1);
    for key in ["triggerRunId", "providerEventReceiptId"] {
        uuid::Uuid::parse_str(accepted.1[key].as_str().unwrap()).unwrap();
    }
    assert_eq!(
        request(&hub, MANUAL, &dispatch, Some(delivery.clone())).await,
        accepted
    );
    let mut changed = delivery.clone();
    changed["input"]["stage"] = json!("prod");
    expect_error(
        request(&hub, MANUAL, &dispatch, Some(changed)).await,
        StatusCode::CONFLICT,
        "dispatch_conflict",
    );
    assert!(claim(&hub, &secondary).await.is_none());
    let prepare = claim(&hub, &primary).await.unwrap();
    uuid::Uuid::parse_str(&prepare.run_id).unwrap();
    assert_ne!(prepare.run_id, accepted.1["triggerRunId"]);
    assert_eq!(prepare.workspace, WORKSPACE);
    assert_eq!(prepare.expected_cwd.as_deref(), Some("/workspace/payments"));
    assert_eq!(prepare.agent.provider, "codex");
    assert_eq!(prepare.agent.model.as_deref(), Some("fixture-v1"));
    assert_eq!(prepare.prompt, "prepare test");
    assert_eq!(
        report(&hub, &primary, &prepare, "running").await,
        StatusCode::NO_CONTENT
    );
    assert!(claim(&hub, &primary).await.is_none());
    assert!(claim(&hub, &secondary).await.is_none());

    let next_flow = SEQUENCE_FLOW
        .replace("environment: archive", "environment: runner")
        .replace("agent: reviewer", "agent: default")
        .replace("review ${{", "changed ${{");
    let latest = install_reply(
        request(
            &hub,
            INSTALL,
            &configure,
            Some(bundle(ROUTED_HUB, &next_flow)),
        )
        .await,
        2,
    );
    drop(hub);
    drop(denied);
    drop(store);
    let hub = app(open(), true);
    let replay = request(&hub, MANUAL, &dispatch, Some(delivery.clone())).await;
    assert_eq!(replay.0, StatusCode::OK);
    same_sequence_receipt(&replay.1, &accepted.1);
    assert!(claim(&hub, &secondary).await.is_none());
    assert_eq!(
        report(&hub, &primary, &prepare, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        report(&hub, &primary, &prepare, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        report(&hub, &primary, &prepare, "failed").await,
        StatusCode::CONFLICT
    );
    let review = claim(&hub, &secondary).await.unwrap();
    uuid::Uuid::parse_str(&review.run_id).unwrap();
    assert_ne!(review.run_id, prepare.run_id);
    assert_ne!(review.run_id, accepted.1["triggerRunId"]);
    assert_eq!(review.workspace, ARCHIVE);
    assert_eq!(review.expected_cwd.as_deref(), Some("/workspace/archive"));
    assert_eq!(review.agent.provider, "claude");
    assert_eq!(review.agent.mode.as_deref(), Some("review"));
    assert_eq!(review.prompt, "review test");
    assert_eq!(
        report(&hub, &secondary, &review, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    let finished = request(&hub, MANUAL, &dispatch, Some(delivery)).await;
    assert_eq!(finished.0, StatusCode::OK);
    same_sequence_receipt(&finished.1, &accepted.1);
    assert_eq!(finished.1["workflowStatus"], "succeeded");
    assert_eq!(counts(&org).0, initial_counts.0 + 1);
    assert!(claim(&hub, &primary).await.is_none());
    assert!(claim(&hub, &secondary).await.is_none());

    let mut failure = manual(&latest["versionId"], "failed-sequence");
    failure["input"] = json!({"stage":"prod"});
    let accepted = request(&hub, MANUAL, &dispatch, Some(failure.clone())).await;
    assert_eq!(accepted.0, StatusCode::OK, "{:?}", accepted.1);
    let prepare = claim(&hub, &primary).await.unwrap();
    assert_eq!(prepare.prompt, "prepare prod");
    assert_eq!(
        report(&hub, &primary, &prepare, "failed").await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        report(&hub, &primary, &prepare, "failed").await,
        StatusCode::NO_CONTENT
    );
    assert!(claim(&hub, &primary).await.is_none());
    assert!(claim(&hub, &secondary).await.is_none());
    let finished = request(&hub, MANUAL, &dispatch, Some(failure)).await;
    assert_eq!(finished.0, StatusCode::OK);
    same_sequence_receipt(&finished.1, &accepted.1);
    assert_eq!(finished.1["workflowStatus"], "failed");
    assert_eq!(counts(&org).0, initial_counts.0 + 2);
}

#[tokio::test]
async fn sqlite_manual_sequence_preserves_receipt_and_runs_steps_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("manual-sequence.sqlite");
    assert_manual_sequence(
        || Store::open(&path, BOOTSTRAP).unwrap(),
        |org| {
            rusqlite::Connection::open(&path)
                .unwrap()
                .query_row(DELIVERY_COUNTS, [org], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_manual_sequence_preserves_receipt_and_runs_steps_in_order() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_manual_sequence(
        || Store::open_postgres(&dsn, BOOTSTRAP).unwrap(),
        |org| {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mut db = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
                        let row = db.query_one(DELIVERY_COUNTS, &[&org]).unwrap();
                        (row.get(0), row.get(1))
                    })
                    .join()
                    .unwrap()
            })
        },
    )
    .await;
}

async fn assert_manual_sequence_grant_loss(open: impl Fn() -> Store) {
    const ARCHIVE: &str = "ws_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const FIRST_AGENT: &str = "agt_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const NEXT_AGENT: &str = "agt_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let temp = tempfile::tempdir().unwrap();
    let org = format!("project-sequence-grants-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let primary = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let secondary = store
        .enroll(&org, "secondary", [ARCHIVE.into()].into())
        .unwrap();
    let app = |archive: bool| {
        let path = temp
            .path()
            .join(if archive { "full.json" } else { "revoked.json" });
        let mut environments = json!({
            "runner":{"daemon":"primary","cwd":"/workspace/payments","workspaceId":WORKSPACE,"providers":["codex"]},
        });
        if archive {
            environments["archive"] = json!({
                "daemon":"secondary","cwd":"/workspace/archive","workspaceId":ARCHIVE,"providers":["claude"],
            });
        }
        std::fs::write(
            &path,
            json!({"version":1,"projects":[{
                "organization":org,"projectSlug":PROJECT,"environments":environments,
            }]})
            .to_string(),
        )
        .unwrap();
        router_with_project_grants(
            AppState {
                store: open(),
                integration: None,
            },
            NativeIngress::default(),
            ProjectGrants::open(&path).unwrap(),
        )
    };
    let hub = app(true);
    let revoked = app(false);
    let revision = install_reply(
        request(
            &hub,
            INSTALL,
            &configure,
            Some(bundle(ROUTED_HUB, SEQUENCE_FLOW)),
        )
        .await,
        1,
    );
    assert!(claim(&hub, &primary).await.is_none());
    assert!(claim(&hub, &secondary).await.is_none());

    for remove_before_success in [true, false] {
        let label = if remove_before_success {
            "future-grant-loss"
        } else {
            "active-grant-loss"
        };
        let mut body = manual(&revision["versionId"], label);
        body["input"] = json!({"stage":"test"});
        let accepted = request(&hub, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(accepted.0, StatusCode::OK, "{label}: {:?}", accepted.1);
        assert_eq!(accepted.1["workflowStatus"], "running");
        let parent = accepted.1["triggerRunId"].as_str().unwrap();
        let first = claim(&hub, &primary).await.unwrap();

        let completion = json!({
            "lease_token":first.lease_token,"status":"succeeded",
            "agent_id":FIRST_AGENT,"session_available":true,
        });
        assert_eq!(
            worker_report(&hub, &secondary, &first.run_id, completion.clone()).await,
            StatusCode::NOT_FOUND,
            "{label}: wrong worker"
        );
        assert_eq!(
            worker_report(&hub, &primary, parent, completion.clone()).await,
            StatusCode::NOT_FOUND,
            "{label}: public run is not a job ID"
        );
        assert!(claim(&hub, &secondary).await.is_none());
        assert_eq!(
            request(&hub, MANUAL, &dispatch, Some(body.clone())).await,
            accepted
        );

        let completion_app = if remove_before_success {
            &revoked
        } else {
            &hub
        };
        assert_eq!(
            worker_report(completion_app, &primary, &first.run_id, completion.clone()).await,
            StatusCode::NO_CONTENT,
            "{label}: legitimate predecessor completion"
        );
        if remove_before_success {
            assert!(
                claim(&hub, &secondary).await.is_none(),
                "{label}: unauthorized successor"
            );
        } else {
            let next = claim(&hub, &secondary).await.unwrap();
            assert_eq!(next.workspace, ARCHIVE);
            assert_eq!(next.prompt, "review test");
            assert!(next.agent_id.is_none());
            let mut running = json!({
                "lease_token":next.lease_token,"status":"running",
                "agent_id":NEXT_AGENT,"session_available":false,
            });
            assert_eq!(
                worker_report(&hub, &secondary, &next.run_id, running.clone()).await,
                StatusCode::NO_CONTENT,
                "{label}: bind successor agent"
            );
            assert_eq!(
                worker_report(&hub, &primary, &first.run_id, completion.clone()).await,
                StatusCode::NO_CONTENT,
                "{label}: exact predecessor replay"
            );
            let mut changed = completion.clone();
            changed["agent_id"] = json!(NEXT_AGENT);
            assert_eq!(
                worker_report(&hub, &primary, &first.run_id, changed).await,
                StatusCode::CONFLICT,
                "{label}: altered predecessor replay"
            );
            assert_eq!(
                worker_report(&hub, &secondary, &next.run_id, running.clone()).await,
                StatusCode::NO_CONTENT,
                "{label}: successor agent must remain bound"
            );
            assert_eq!(
                worker_report(&revoked, &secondary, &next.run_id, running.clone()).await,
                StatusCode::FORBIDDEN,
                "{label}: revoked running lease"
            );
            running["status"] = json!("succeeded");
            assert_eq!(
                worker_report(&hub, &secondary, &next.run_id, running).await,
                StatusCode::CONFLICT,
                "{label}: restoring grants must not reopen the lease"
            );
        }

        let failed = request(&hub, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(failed.0, StatusCode::OK, "{label}: {:?}", failed.1);
        same_sequence_receipt(&failed.1, &accepted.1);
        assert_eq!(failed.1["workflowStatus"], "failed", "{label}");
        assert_eq!(
            worker_report(&hub, &primary, &first.run_id, completion).await,
            StatusCode::NO_CONTENT,
            "{label}: exact terminal replay"
        );
        assert_eq!(request(&hub, MANUAL, &dispatch, Some(body)).await, failed);
        assert!(claim(&hub, &primary).await.is_none());
        assert!(claim(&hub, &secondary).await.is_none());
    }

    // The ninth rendered prompt crosses the workflow bound even though no step
    // crosses its individual limit. The rejected delivery key remains usable.
    let steps = (0..9).map(|i| format!(
        "  - id: step-{i}\n    environment: runner\n    agent: default\n    prompt: '${{{{ paseo.prompt }}}}'\n"
    )).collect::<String>();
    let flow = format!("name: deploy\non: manual.run\nsteps:\n{steps}");
    let large = install_reply(
        request(&hub, INSTALL, &configure, Some(bundle(ROUTED_HUB, &flow))).await,
        2,
    );
    let mut body = manual(&large["versionId"], "aggregate-rendered-limit");
    body["input"] = json!("x".repeat(64 * 1024));
    expect_error(
        request(&hub, MANUAL, &dispatch, Some(body.clone())).await,
        StatusCode::BAD_REQUEST,
        "invalid_input",
    );
    assert!(claim(&hub, &primary).await.is_none());
    assert!(claim(&hub, &secondary).await.is_none());
    body["input"] = json!("small enough");
    let corrected = request(&hub, MANUAL, &dispatch, Some(body)).await;
    assert_eq!(corrected.0, StatusCode::OK, "{:?}", corrected.1);
    let first = claim(&hub, &primary).await.unwrap();
    assert_eq!(first.prompt, "small enough");
    assert_eq!(
        report(&hub, &primary, &first, "failed").await,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn sqlite_manual_sequence_grant_loss_cannot_advance_or_replace_a_successor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sequence-grants.sqlite");
    assert_manual_sequence_grant_loss(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_manual_sequence_grant_loss_cannot_advance_or_replace_a_successor() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_manual_sequence_grant_loss(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

const TYPED_SEQUENCE: &str = r#"
name: deploy
on: manual.run
steps:
  - id: prepare
    environment: runner
    agent: default
    prompt: Pick a repository
    output:
      schema:
        type: object
        additionalProperties: false
        required: [repo, detail]
        properties:
          repo: {type: string}
          detail:
            type: object
            additionalProperties: false
            required: [count]
            properties:
              count: {type: integer}
  - id: review
    environment: runner
    agent: default
    prompt: 'Review ${{ steps.prepare.outputs.repo }} count=${{ steps.prepare.outputs.detail.count }}'
"#;

async fn assert_typed_sequence(open: impl Fn() -> Store) {
    const OUTPUT: &str = "x-pilsner-step-output";
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("grants.json");
    let store = open();
    let org = format!("typed-sequence-{}", uuid::Uuid::new_v4().simple());
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let worker = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let app = application(store.clone(), &path, &org, WORKSPACE);
    for invalid in [
        TYPED_SEQUENCE.replace("steps.prepare.outputs.repo", "steps.review.outputs.repo"),
        TYPED_SEQUENCE.replace(
            "steps.prepare.outputs.detail.count",
            "steps.prepare.outputs.detail.unknown",
        ),
        TYPED_SEQUENCE.replace("Pick a repository", "${{ steps.review.outputs.repo }}"),
        TYPED_SEQUENCE.replace("repo: {type: string}", "repo: {type: impossible}"),
    ] {
        assert_eq!(
            request(&app, INSTALL, &configure, Some(bundle(HUB, &invalid)))
                .await
                .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let version = install_reply(
        request(&app, INSTALL, &configure, Some(bundle(HUB, TYPED_SEQUENCE))).await,
        1,
    );
    let caps = &[PROJECT_BINDING, OUTPUT];
    assert!(claim_json(&app, &worker, caps).await.is_null());
    for (key, output) in [
        ("missing-output", None),
        ("bad-output", Some(json!({"repo":7,"detail":{"count":2}}))),
    ] {
        let body = manual(&version["versionId"], key);
        let first = request(&app, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(first.0, StatusCode::OK, "{:?}", first.1);
        assert!(claim(&app, &worker).await.is_none());
        let job = claim_json(&app, &worker, caps).await;
        assert_eq!(job["output_schema"]["properties"]["repo"]["type"], "string");
        let mut report = json!({"lease_token":job["lease_token"],"status":"succeeded"});
        if let Some(output) = output {
            report["output"] = output;
        }
        let job_id = job["run_id"].as_str().unwrap();
        assert_eq!(
            worker_report(&app, &worker, job_id, report.clone()).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            worker_report(&app, &worker, job_id, report).await,
            StatusCode::NO_CONTENT
        );
        assert!(claim_json(&app, &worker, caps).await.is_null());
        let replay = request(&app, MANUAL, &dispatch, Some(body)).await;
        assert_eq!(replay.0, StatusCode::OK);
        same_sequence_receipt(&replay.1, &first.1);
        assert_eq!(replay.1["workflowStatus"], "failed");
    }

    let body = manual(&version["versionId"], "valid-output");
    let first = request(&app, MANUAL, &dispatch, Some(body.clone())).await;
    assert_eq!(first.0, StatusCode::OK, "{:?}", first.1);
    let job = claim_json(&app, &worker, caps).await;
    assert_eq!(job["prompt"], "Pick a repository");
    assert_eq!(
        job["output_schema"]["properties"]["detail"]["properties"]["count"]["type"],
        "integer"
    );
    let job_id = job["run_id"].as_str().unwrap();
    let literal = "${{ steps.prepare.outputs.detail.count }}";
    let success = json!({"lease_token":job["lease_token"],"status":"succeeded",
        "output":{"repo":literal,"detail":{"count":8}}});
    assert_eq!(
        worker_report(&app, &worker, job_id, success.clone()).await,
        StatusCode::NO_CONTENT
    );
    drop(app);
    drop(store);

    let app = application(open(), &path, &org, WORKSPACE);
    assert_eq!(
        worker_report(&app, &worker, job_id, success.clone()).await,
        StatusCode::NO_CONTENT
    );
    let mut changed = success;
    changed["output"]["repo"] = json!("a different repository");
    assert_eq!(
        worker_report(&app, &worker, job_id, changed).await,
        StatusCode::CONFLICT
    );
    let next = claim_json(&app, &worker, caps).await;
    assert_ne!(next["run_id"], job["run_id"]);
    assert_eq!(next["prompt"], format!("Review {literal} count=8"));
    assert!(next.get("output_schema").is_none_or(Value::is_null));
    assert!(claim_json(&app, &worker, caps).await.is_null());
    assert_eq!(
        worker_report(
            &app,
            &worker,
            next["run_id"].as_str().unwrap(),
            json!({"lease_token":next["lease_token"],"status":"succeeded"})
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let replay = request(&app, MANUAL, &dispatch, Some(body)).await;
    assert_eq!(replay.0, StatusCode::OK);
    same_sequence_receipt(&replay.1, &first.1);
    assert_eq!(replay.1["workflowStatus"], "succeeded");
    assert!(claim_json(&app, &worker, caps).await.is_null());

    // A producer can also be the final job. Never copy its private result
    // to the unpaged activity view, which carries legacy worker details.
    let producer = TYPED_SEQUENCE.split_once("  - id: review").unwrap().0;
    let version = install_reply(
        request(&app, INSTALL, &configure, Some(bundle(HUB, producer))).await,
        2,
    );
    let body = manual(&version["versionId"], "single-output");
    let accepted = request(&app, MANUAL, &dispatch, Some(body.clone())).await;
    assert_eq!(accepted.0, StatusCode::OK);
    assert!(claim(&app, &worker).await.is_none());
    let job = claim_json(&app, &worker, caps).await;
    let sensitive = "private-result-fixture";
    assert_eq!(
        worker_report(
            &app,
            &worker,
            job["run_id"].as_str().unwrap(),
            json!({"lease_token":job["lease_token"],"status":"succeeded",
               "output":{"repo":sensitive,"detail":{"count":3}}}),
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let completed = request(&app, MANUAL, &dispatch, Some(body)).await;
    same_sequence_receipt(&completed.1, &accepted.1);
    assert_eq!(completed.1["workflowStatus"], "succeeded");
    assert!(!completed.1.to_string().contains(sensitive));
    let history = serde_json::to_string(&open().activity(&org, 10, 0, None).unwrap()).unwrap();
    assert!(history.contains(accepted.1["triggerRunId"].as_str().unwrap()));
    assert!(!history.contains(sensitive));

    // An otherwise valid schema result cannot inject a NUL into a CLI argument
    // or overflow a prompt. Both errors must leave the successor unclaimed.
    let with_prefix = TYPED_SEQUENCE.replace("Review ", &"x".repeat(1024));
    let version = install_reply(
        request(&app, INSTALL, &configure, Some(bundle(HUB, &with_prefix))).await,
        3,
    );
    for (key, repo) in [
        ("oversize-output", "x".repeat(65000)),
        ("nul-output", "a\0b".into()),
    ] {
        let body = manual(&version["versionId"], key);
        let admitted = request(&app, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(admitted.0, StatusCode::OK);
        let job = claim_json(&app, &worker, caps).await;
        assert_eq!(
            worker_report(
                &app,
                &worker,
                job["run_id"].as_str().unwrap(),
                json!({"lease_token":job["lease_token"],"status":"succeeded",
                   "output":{"repo":repo,"detail":{"count":3}}}),
            )
            .await,
            StatusCode::NO_CONTENT
        );
        let failed = request(&app, MANUAL, &dispatch, Some(body)).await;
        same_sequence_receipt(&failed.1, &admitted.1);
        assert_eq!(failed.1["workflowStatus"], "failed");
        assert!(claim_json(&app, &worker, caps).await.is_null());
    }
}

#[tokio::test]
async fn sqlite_typed_sequence_checks_output_and_renders_successor_after_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("typed-sequence.sqlite");
    assert_typed_sequence(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_typed_sequence_checks_output_and_renders_successor_after_reopen() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_typed_sequence(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

const ALL_SKIPPED: &str = "
name: deploy
on: manual.run
steps:
  - id: only
    environment: runner
    agent: default
    if: 'false'
    prompt: Must not run
";

const CONDITIONAL_FLOW: &str = r#"
name: deploy
on: manual.run
steps:
  - id: before
    environment: runner
    agent: default
    if: 'false'
    prompt: Must not run before
    output:
      schema:
        type: object
        additionalProperties: false
        required: [flag]
        properties:
          flag: {type: boolean}
  - id: prepare
    environment: runner
    agent: default
    if: 'true || steps.before.outputs.flag == true'
    prompt: Check the fixture
    output:
      schema:
        type: object
        additionalProperties: false
        required: [detail, note]
        properties:
          detail:
            type: object
            additionalProperties: false
            required: [count]
            properties:
              count: {type: integer}
          note: {type: string}
  - id: middle
    environment: runner
    agent: default
    if: 'steps.prepare.outputs.detail.count != 8'
    prompt: Must not run in the middle
    output:
      schema:
        type: object
        additionalProperties: false
        required: [flag]
        properties:
          flag: {type: boolean}
  - id: review
    environment: runner
    agent: default
    if: 'steps.prepare.outputs.detail.count == 8'
    prompt: Review the fixture
  - id: after
    environment: runner
    agent: default
    if: 'false && steps.middle.outputs.flag == true'
    prompt: Must not run after
"#;

async fn assert_conditional_manual_workflows(open: impl Fn() -> Store) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("grants.json");
    let org = format!("conditional-sequence-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let worker = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let mut app = application(store.clone(), &path, &org, WORKSPACE);
    let caps = &[PROJECT_BINDING, "x-pilsner-step-output"];
    assert!(claim_json(&app, &worker, caps).await.is_null());

    let both_skipped = format!(
        "{ALL_SKIPPED}  - id: second\n    environment: runner\n    agent: default\n    if: 'false'\n    prompt: Neither should run\n"
    );
    for (index, flow, delivery) in [
        (1, ALL_SKIPPED, "single-skipped"),
        (2, both_skipped.as_str(), "all-skipped"),
    ] {
        let revision = install_reply(
            request(&app, INSTALL, &configure, Some(bundle(HUB, flow))).await,
            index,
        );
        let input = manual(&revision["versionId"], delivery);
        let first = request(&app, MANUAL, &dispatch, Some(input.clone())).await;
        assert_eq!(first.0, StatusCode::OK, "{:?}", first.1);
        assert_eq!(first.1["workflowStatus"], "succeeded");
        uuid::Uuid::parse_str(first.1["triggerRunId"].as_str().unwrap()).unwrap();
        uuid::Uuid::parse_str(first.1["providerEventReceiptId"].as_str().unwrap()).unwrap();
        assert!(claim_json(&app, &worker, caps).await.is_null());
        assert_eq!(request(&app, MANUAL, &dispatch, Some(input)).await, first);
    }

    for invalid in [
        ALL_SKIPPED.replace("if: 'false'", "if: false"),
        ALL_SKIPPED.replace("if: 'false'", "if: null"),
        ALL_SKIPPED.replace("if: 'false'", "if: 'paseo.inputs.undeclared'"),
        CONDITIONAL_FLOW.replace(
            "steps.before.outputs.flag",
            "steps.before.outputs.undeclared",
        ),
        CONDITIONAL_FLOW.replace("steps.before.outputs.flag", "steps.prepare.outputs.note"),
        CONDITIONAL_FLOW.replace("steps.before.outputs.flag", "steps.middle.outputs.flag"),
    ] {
        assert_eq!(
            request(&app, INSTALL, &configure, Some(bundle(HUB, &invalid)))
                .await
                .0,
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }

    let missing = CONDITIONAL_FLOW.replace(
        "prompt: Review the fixture",
        "prompt: 'Review ${{ steps.middle.outputs.flag }}'",
    );
    let sensitive = "private-condition-output-fixture";
    let unresolved = CONDITIONAL_FLOW.replace(
        "if: 'steps.prepare.outputs.detail.count == 8'",
        "if: 'steps.middle.outputs.flag == true'",
    );
    for (index, flow, key) in [
        (3, CONDITIONAL_FLOW, "ordered-conditionals"),
        (4, missing.as_str(), "skipped-output-reference"),
        (5, unresolved.as_str(), "skipped-condition-reference"),
    ] {
        let revision = install_reply(
            request(&app, INSTALL, &configure, Some(bundle(HUB, flow))).await,
            index,
        );
        let input = manual(&revision["versionId"], key);
        let first = request(&app, MANUAL, &dispatch, Some(input.clone())).await;
        assert_eq!(first.0, StatusCode::OK, "{:?}", first.1);
        assert_eq!(first.1["workflowStatus"], "running");

        let request_job = claim_json(&app, &worker, caps).await;
        assert_eq!(request_job["prompt"], "Check the fixture");
        assert_eq!(
            request_job["output_schema"]["properties"]["note"]["type"],
            "string"
        );
        assert!(claim_json(&app, &worker, caps).await.is_null());
        let job_id = request_job["run_id"].as_str().unwrap();
        let report = json!({"lease_token":request_job["lease_token"], "status":"succeeded",
                            "output":{"detail":{"count":8},"note":sensitive}});
        assert_eq!(
            worker_report(&app, &worker, job_id, report.clone()).await,
            StatusCode::NO_CONTENT
        );
        drop(app);
        app = application(open(), &path, &org, WORKSPACE);
        assert_eq!(
            worker_report(&app, &worker, job_id, report.clone()).await,
            StatusCode::NO_CONTENT
        );

        let next = claim_json(&app, &worker, caps).await;
        let final_status = if index == 3 {
            assert_ne!(next["run_id"], request_job["run_id"]);
            assert_eq!(next["prompt"], "Review the fixture");
            assert!(next.get("output_schema").is_none_or(Value::is_null));
            assert!(claim_json(&app, &worker, caps).await.is_null());
            assert_eq!(
                worker_report(
                    &app,
                    &worker,
                    next["run_id"].as_str().unwrap(),
                    json!({"lease_token":next["lease_token"], "status":"succeeded"}),
                )
                .await,
                StatusCode::NO_CONTENT
            );
            "succeeded"
        } else {
            assert!(next.is_null(), "Missing output must not release a job");
            "failed"
        };
        let completed = request(&app, MANUAL, &dispatch, Some(input.clone())).await;
        assert_eq!(completed.0, StatusCode::OK, "{:?}", completed.1);
        same_sequence_receipt(&completed.1, &first.1);
        assert_eq!(completed.1["workflowStatus"], final_status);
        assert!(!completed.1.to_string().contains(sensitive));
        assert_eq!(
            worker_report(&app, &worker, job_id, report).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            request(&app, MANUAL, &dispatch, Some(input)).await,
            completed
        );
        assert!(claim_json(&app, &worker, caps).await.is_null());
    }

    let history = serde_json::to_string(&open().activity(&org, 10, 0, None).unwrap()).unwrap();
    assert!(!history.contains(sensitive));
}

#[tokio::test]
async fn sqlite_manual_workflow_conditions_skip_jobs_and_preserve_receipts() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("conditional-sequence.sqlite");
    assert_conditional_manual_workflows(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_manual_workflow_conditions_skip_jobs_and_preserve_receipts() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_conditional_manual_workflows(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
async fn sqlite_project_install_and_manual_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project-install.sqlite");
    assert_project_install(
        || Store::open(&path, BOOTSTRAP).unwrap(),
        || {
            // This temporary fixture now has a queued single-workflow delivery.
            // Remove the v12 through v19 additions to recreate the previous layout.
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute_batch(
                    "DROP TABLE workflow_notices; DROP TABLE workflow_outcomes; DROP INDEX runs_conversation; DROP INDEX hub_swarm_schedule_jobs; ALTER TABLE runs DROP COLUMN swarm_schedule; ALTER TABLE runs DROP COLUMN experiment_schedule; ALTER TABLE runs DROP COLUMN conversation_key; DROP TABLE execution_attachments; DROP TABLE project_step_candidates;
                 DROP TABLE IF EXISTS project_run_steps;
                 DROP TABLE IF EXISTS project_run_sequences;
                 DROP TABLE IF EXISTS project_sequences;
                 DROP TABLE project_run_routing;
                 DROP TABLE project_workflow_routing;
                 DROP TABLE project_run_workflows;
                 DROP TABLE project_workflows;
                 PRAGMA user_version=11;",
                )
                .unwrap();
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_project_install_and_manual_dispatch() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    let open = || Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    assert_project_install(open, || {}).await;
    assert_project_routing(open).await;
}

const OUTPUT_ROUTE_FLOW: &str = r#"
name: deploy
on: manual.run
steps:
  - id: choose
    environment: runner
    agent: agent-runner
    prompt: Pick a destination
    output:
      schema:
        type: object
        required: [target]
        properties:
          target:
            type: object
            required: [route]
            properties:
              route: {type: string, enum: [runner, vault]}
  - id: work
    environment: '${{ steps.choose.outputs.target.route }}'
    agent: 'agent-${{ steps.choose.outputs.target.route }}'
    prompt: Process the chosen destination
"#;

const REFERENCED_OUTPUT_ROUTE_FLOW: &str = r#"
name: deploy
on: manual.run
steps:
  - id: choose
    environment: runner
    agent: agent-runner
    prompt: Pick a destination
    output:
      schema:
        $ref: '#/$defs/envelope'
        $defs:
          envelope:
            type: object
            required: [target]
            properties:
              target: {$ref: '#/$defs/target~1result'}
          target/result:
            type: object
            required: [route]
            properties:
              route: {$ref: '#/definitions/route~0choice'}
        definitions:
          route~choice: {type: string, enum: [runner, vault]}
  - id: work
    environment: '${{ steps.choose.outputs.target.route }}'
    agent: 'agent-${{ steps.choose.outputs.target.route }}'
    if: 'steps.choose.outputs.target.route == "vault"'
    prompt: 'Process destination ${{ steps.choose.outputs.target.route }}'
"#;

fn invalid_referenced_output_routes(flow: &str) -> Vec<(&'static str, String)> {
    let mut invalid = vec![
        (
            "unknown",
            flow.replace("#/definitions/route~0choice", "#/definitions/missing"),
        ),
        (
            "cyclic",
            flow.replace("#/definitions/route~0choice", "#/$defs/envelope"),
        ),
        (
            "nonlocal",
            flow.replace(
                "#/definitions/route~0choice",
                "https://example.invalid/schema.json",
            ),
        ),
        (
            "anchor",
            flow.replace("#/definitions/route~0choice", "#route"),
        ),
        (
            "unsupported target",
            flow.replace(
                "enum: [runner, vault]",
                "enum: [runner, vault], pattern: '.*'",
            ),
        ),
        (
            "ref with a constraint sibling",
            flow.replace(
                "'#/$defs/target~1result'",
                "'#/$defs/target~1result', type: object",
            ),
        ),
    ];

    // The authored schema fits in 16 KiB; copying the same definition into
    // distinct properties pushes the worker's expanded schema over the limit.
    let description = "x".repeat(1024);
    let mut aliases = String::new();
    for n in 0..20 {
        aliases.push_str(&format!(
            "              alias{n}: {{$ref: '#/definitions/route~0choice'}}\n"
        ));
    }
    let oversized = flow
        .replace(
            "        definitions:\n",
            &format!("{aliases}        definitions:\n"),
        )
        .replace(
            "enum: [runner, vault]}",
            &format!("enum: [runner, vault], description: '{description}'}}"),
        );
    invalid.push(("expanded byte limit", oversized));
    invalid
}

enum OutputRouteFixture {
    Direct,
    Computed,
    References,
}

async fn assert_output_project_routing(open: impl Fn() -> Store) {
    assert_route_bindings(&open, OutputRouteFixture::Direct).await;
    assert_route_bindings(&open, OutputRouteFixture::Computed).await;
}

async fn assert_route_bindings(open: impl Fn() -> Store, fixture: OutputRouteFixture) {
    const VALIDATE: &str = "/api/v1/configurations/validate";
    const ARCHIVE: &str = "ws_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const CAPS: &[&str] = &[PROJECT_BINDING, "x-pilsner-step-output"];
    let dir = tempfile::tempdir().unwrap();
    let org = format!("output-routes-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let primary = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let secondary = store
        .enroll(&org, "secondary", [ARCHIVE.into()].into())
        .unwrap();
    drop(store);

    let app = |archive_provider| {
        let path = dir.path().join("route-grants.json");
        std::fs::write(
            &path,
            json!({"version":1,"projects":[{
                "organization":org,"projectSlug":PROJECT,"environments":{
                    "runner":{"daemon":"primary","cwd":"/workspace/payments",
                        "workspaceId":WORKSPACE,"providers":["codex"]},
                    "vault":{"daemon":"secondary","cwd":"/workspace/archive",
                        "workspaceId":ARCHIVE,"providers":[archive_provider]},
                },
            }]})
            .to_string(),
        )
        .unwrap();
        router_with_project_grants(
            AppState {
                store: open(),
                integration: None,
            },
            NativeIngress::default(),
            ProjectGrants::open(&path).unwrap(),
        )
    };
    let hub = ROUTED_HUB
        .replace("  archive:", "  vault:")
        .replace("  default:", "  agent-runner:")
        .replace("  reviewer:", "  agent-vault:");
    let computed = matches!(fixture, OutputRouteFixture::Computed);
    let referenced = matches!(fixture, OutputRouteFixture::References);
    let flow = match fixture {
        OutputRouteFixture::Computed => OUTPUT_ROUTE_FLOW
            .replace(
                "steps.choose.outputs.target.route }}'",
                "values.destination }}'",
            )
            .replace(
                "agent-${{ values.destination }}",
                "agent-${{ values.alias }}",
            )
            .replace(
                "steps:\n",
                r#"inputs:
  target: {type: string, choices: [runner, vault]}
values:
  destination: 'paseo.inputs.target ?? steps.choose.outputs.target.route'
  alias: 'values.destination'
steps:
"#,
            ),
        OutputRouteFixture::Direct => OUTPUT_ROUTE_FLOW.into(),
        OutputRouteFixture::References => REFERENCED_OUTPUT_ROUTE_FLOW.into(),
    };
    let (header, steps) = flow.split_once("  - id: choose\n").unwrap();
    let (producer, consumer) = steps.split_once("  - id: work\n").unwrap();
    let invalid = [
        flow.replace("[runner, vault]", "[runner, vault, unknown]"),
        flow.replace(", enum: [runner, vault]", ""),
        flow.replace("required: [route]", "required: []"),
        flow.replace("required: [target]", "required: []"),
        flow.replace("outputs.target.route", "outputs.target.unknown"),
        format!("{header}  - id: work\n{consumer}  - id: choose\n{producer}"),
    ];
    let first_app = app("claude");
    if computed {
        let hidden = flow.replace("values.alias }}", "values.alias ?? paseo.prompt }}");
        for path in [VALIDATE, INSTALL] {
            expect_error(
                request(&first_app, path, &configure, Some(bundle(&hub, &hidden))).await,
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_configuration",
            );
        }
    }
    for route in [VALIDATE, INSTALL] {
        for flow in &invalid {
            let result = request(&first_app, route, &configure, Some(bundle(&hub, flow))).await;
            assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY, "{:?}", result.1);
        }
    }
    if referenced {
        for (case, invalid) in invalid_referenced_output_routes(&flow) {
            for path in [VALIDATE, INSTALL] {
                let result =
                    request(&first_app, path, &configure, Some(bundle(&hub, &invalid))).await;
                assert_eq!(
                    result.0,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{case}, {path}: {:?}",
                    result.1
                );
                assert_eq!(
                    result.1["code"],
                    if path == VALIDATE {
                        "invalid_bundle"
                    } else {
                        "invalid_configuration_bundle"
                    },
                    "{case}, {path}: {:?}",
                    result.1
                );
                assert_eq!(
                    result.1["issues"][0]["path"],
                    json!(["files", ".paseo/workflows/deploy.yml", "steps", 0, "output"]),
                    "{case}, {path}: {:?}",
                    result.1
                );
            }
        }
        assert_eq!(
            request(&first_app, VALIDATE, &configure, Some(bundle(&hub, &flow)))
                .await
                .0,
            StatusCode::OK,
        );
    }
    // Each environment permits only its paired provider. Cross-product validation
    // would refuse this otherwise valid configuration.
    let revision = install_reply(
        request(&first_app, INSTALL, &configure, Some(bundle(&hub, &flow))).await,
        1,
    );
    assert!(claim_with(&first_app, &primary, CAPS).await.is_none());
    let body = manual(&revision["versionId"], "valid-output-route");
    expect_error(
        request(&first_app, MANUAL, &dispatch, Some(body.clone())).await,
        StatusCode::CONFLICT,
        "daemon_offline",
    );
    assert!(claim_with(&first_app, &secondary, CAPS).await.is_none());
    let admitted = request(&first_app, MANUAL, &dispatch, Some(body.clone())).await;
    assert_eq!(admitted.0, StatusCode::OK, "{:?}", admitted.1);
    assert_eq!(admitted.1["workflowStatus"], "running");
    let first = claim_with(&first_app, &primary, CAPS).await.unwrap();
    assert!(claim_with(&first_app, &secondary, CAPS).await.is_none());
    assert_eq!(
        first.output_schema.as_ref().unwrap()["properties"]["target"]["properties"]["route"]["enum"],
        json!(["runner", "vault"])
    );
    if referenced {
        assert_eq!(
            first.output_schema,
            Some(json!({
                "type": "object", "required": ["target"], "properties": {
                    "target": {"type": "object", "required": ["route"], "properties": {
                        "route": {"type": "string", "enum": ["runner", "vault"]}
                    }}
                }
            }))
        );
    }

    let success = |job: &Job, route: &str| {
        json!({
            "lease_token":job.lease_token,"status":"succeeded",
            "output":{"target":{"route":route}},
        })
    };
    drop(first_app);
    let restarted = app("claude");
    assert_eq!(
        worker_report(
            &restarted,
            &primary,
            &first.run_id,
            success(&first, "vault")
        )
        .await,
        StatusCode::NO_CONTENT
    );
    drop(restarted);
    let restarted = app("claude");
    assert_eq!(
        worker_report(
            &restarted,
            &primary,
            &first.run_id,
            success(&first, "vault")
        )
        .await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        worker_report(
            &restarted,
            &primary,
            &first.run_id,
            success(&first, "runner")
        )
        .await,
        StatusCode::CONFLICT
    );
    assert!(claim_with(&restarted, &primary, CAPS).await.is_none());
    let chosen = claim_with(&restarted, &secondary, CAPS).await.unwrap();
    assert_ne!(chosen.run_id, first.run_id);
    assert_eq!(chosen.workspace, ARCHIVE);
    assert_eq!(chosen.expected_cwd.as_deref(), Some("/workspace/archive"));
    assert_eq!(chosen.agent.provider, "claude");
    assert_eq!(chosen.agent.mode.as_deref(), Some("review"));
    assert_eq!(
        chosen.prompt,
        if referenced {
            "Process destination vault"
        } else {
            "Process the chosen destination"
        },
    );
    assert_eq!(
        report(&restarted, &secondary, &chosen, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    let replayed = request(&restarted, MANUAL, &dispatch, Some(body)).await;
    assert_eq!(replayed.0, StatusCode::OK, "{:?}", replayed.1);
    same_sequence_receipt(&replayed.1, &admitted.1);
    assert_eq!(replayed.1["workflowStatus"], "succeeded");
    assert!(claim_with(&restarted, &secondary, CAPS).await.is_none());

    if referenced {
        let body = manual(&revision["versionId"], "ungranted-reference-alternative");
        let narrowed = app("codex");
        expect_error(
            request(&narrowed, MANUAL, &dispatch, Some(body)).await,
            StatusCode::FORBIDDEN,
            "project_grant_changed",
        );
        assert!(claim_with(&restarted, &primary, CAPS).await.is_none());
        assert!(claim_with(&restarted, &secondary, CAPS).await.is_none());

        let body = manual(&revision["versionId"], "reference-condition-false");
        let admitted = request(&restarted, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(admitted.0, StatusCode::OK, "{:?}", admitted.1);
        let first = claim_with(&restarted, &primary, CAPS).await.unwrap();
        assert_eq!(
            worker_report(
                &restarted,
                &primary,
                &first.run_id,
                success(&first, "runner")
            )
            .await,
            StatusCode::NO_CONTENT
        );
        let replayed = request(&restarted, MANUAL, &dispatch, Some(body)).await;
        same_sequence_receipt(&replayed.1, &admitted.1);
        assert_eq!(replayed.1["workflowStatus"], "succeeded");
        assert!(claim_with(&restarted, &primary, CAPS).await.is_none());
        assert!(claim_with(&restarted, &secondary, CAPS).await.is_none());
    }

    for (key, output, archive_provider) in [
        ("invalid-output-route", "unknown", "claude"),
        ("narrowed-output-route", "vault", "codex"),
    ] {
        let body = manual(&revision["versionId"], key);
        let admitted = request(&restarted, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(admitted.0, StatusCode::OK, "{:?}", admitted.1);
        let first = claim_with(&restarted, &primary, CAPS).await.unwrap();
        let completion_app = app(archive_provider);
        assert_eq!(
            worker_report(
                &completion_app,
                &primary,
                &first.run_id,
                success(&first, output)
            )
            .await,
            StatusCode::NO_CONTENT
        );
        // Restoring the original grant cannot revive the successor or pick the
        // still-permitted runner/agent-runner pair.
        let restored = app("claude");
        assert!(claim_with(&restored, &primary, CAPS).await.is_none());
        assert!(claim_with(&restored, &secondary, CAPS).await.is_none());
        let replayed = request(&restored, MANUAL, &dispatch, Some(body)).await;
        assert_eq!(replayed.0, StatusCode::OK, "{:?}", replayed.1);
        same_sequence_receipt(&replayed.1, &admitted.1);
        assert_eq!(replayed.1["workflowStatus"], "failed");
    }

    if computed {
        let mut body = manual(&revision["versionId"], "computed-override");
        body["input"] = json!({"target":"runner"});
        let admitted = request(&restarted, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(admitted.0, StatusCode::OK, "{:?}", admitted.1);
        let first = claim_with(&restarted, &primary, CAPS).await.unwrap();
        let reopened = app("claude");
        assert_eq!(
            worker_report(&reopened, &primary, &first.run_id, success(&first, "vault")).await,
            StatusCode::NO_CONTENT
        );
        assert!(claim_with(&reopened, &secondary, CAPS).await.is_none());
        let job = claim_with(&reopened, &primary, CAPS).await.unwrap();
        assert_eq!(job.workspace, WORKSPACE);
        assert_eq!(job.agent.provider, "codex");
        assert_eq!(job.agent.model.as_deref(), Some("fixture-v1"));
        assert_eq!(job.prompt, "Process the chosen destination");
        assert_eq!(
            report(&reopened, &primary, &job, "succeeded").await,
            StatusCode::NO_CONTENT
        );
        let replayed = request(&reopened, MANUAL, &dispatch, Some(body)).await;
        same_sequence_receipt(&replayed.1, &admitted.1);
        assert_eq!(replayed.1["workflowStatus"], "succeeded");
    }

    // runner is both the current worker and the first (sorted) candidate.
    // Losing the other candidate must still retire the current lease, even
    // if the result later names the remaining, authorized environment.
    let body = manual(&revision["versionId"], "revoke-unselected-candidate");
    let admitted = request(&restarted, MANUAL, &dispatch, Some(body.clone())).await;
    assert_eq!(admitted.0, StatusCode::OK);
    let first = claim_with(&restarted, &primary, CAPS).await.unwrap();
    open().revoke_worker(&org, &secondary.id).unwrap();
    let result = request(&restarted, MANUAL, &dispatch, Some(body)).await;
    same_sequence_receipt(&result.1, &admitted.1);
    assert_eq!(result.1["workflowStatus"], "failed");
    assert_eq!(
        worker_report(
            &restarted,
            &primary,
            &first.run_id,
            success(&first, "runner")
        )
        .await,
        StatusCode::CONFLICT
    );
    assert!(claim_with(&restarted, &primary, CAPS).await.is_none());
    if !computed {
        return;
    }

    // A single input-only expression has no named values or prior outputs.
    // It selects the live worker immediately even with the other one revoked.
    let single = r#"
name: deploy
on: manual.run
inputs:
  target: {type: string, choices: [runner, vault]}
steps:
  - id: work
    environment: '${{ paseo.inputs.target ?? "runner" }}'
    agent: 'agent-${{ paseo.inputs.target ?? "runner" }}'
    prompt: Check the chosen destination
"#;
    let revision = install_reply(
        request(&restarted, INSTALL, &configure, Some(bundle(&hub, single))).await,
        2,
    );
    let body = manual(&revision["versionId"], "computed-single");
    let admitted = request(&restarted, MANUAL, &dispatch, Some(body.clone())).await;
    assert_eq!(admitted.0, StatusCode::OK, "{:?}", admitted.1);
    assert_eq!(admitted.1["workflowStatus"], "running");
    let job = claim_with(&restarted, &primary, CAPS).await.unwrap();
    assert_eq!(job.agent.provider, "codex");
    assert_eq!(job.workspace, WORKSPACE);
    assert_eq!(job.prompt, "Check the chosen destination");
    assert_eq!(
        report(&restarted, &primary, &job, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    let replayed = request(&restarted, MANUAL, &dispatch, Some(body)).await;
    same_sequence_receipt(&replayed.1, &admitted.1);
    assert_eq!(replayed.1["workflowStatus"], "succeeded");
    let mut blocked = manual(&revision["versionId"], "computed-single-offline");
    blocked["input"] = json!({"target":"vault"});
    expect_error(
        request(&restarted, MANUAL, &dispatch, Some(blocked)).await,
        StatusCode::CONFLICT,
        "daemon_offline",
    );
    assert!(claim_with(&restarted, &primary, CAPS).await.is_none());
}

#[tokio::test]
async fn sqlite_project_output_routes_validate_exact_pairs_and_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("output-routes.sqlite");
    assert_output_project_routing(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_project_output_routes_validate_exact_pairs_and_replay() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_output_project_routing(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
async fn sqlite_local_output_schema_refs_preserve_workflow_authority() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("output-schema-refs.sqlite");
    assert_route_bindings(
        || Store::open(&path, BOOTSTRAP).unwrap(),
        OutputRouteFixture::References,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_local_output_schema_refs_preserve_workflow_authority() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_route_bindings(
        || Store::open_postgres(&dsn, BOOTSTRAP).unwrap(),
        OutputRouteFixture::References,
    )
    .await;
}

const NAMED_VALUES_FLOW: &str = r#"
name: deploy
on: manual.run
inputs:
  target: {type: string}
  skip: {type: boolean, default: false}
values:
  selected: 'paseo.inputs.target ?? steps.choose.outputs.name'
  label: '${{ values.selected }}'
  show: 'values.label != "all-skip-target"'
steps:
  - id: choose
    environment: runner
    agent: default
    if: 'paseo.inputs.skip != true && paseo.inputs.target == null'
    prompt: Choose a fixture destination
    output:
      schema:
        type: object
        required: [name]
        additionalProperties: false
        properties:
          name: {type: string}
  - id: work
    environment: runner
    agent: default
    if: 'paseo.inputs.skip != true && values.show'
    prompt: 'Review ${{ values.label }}.'
"#;

const READ_FINAL_VALUES: &str = "SELECT final_values FROM project_run_sequences WHERE run_id=$1";

async fn assert_manual_workflow_values(
    open: impl Fn() -> Store,
    stored: impl Fn(&str) -> Option<String>,
) {
    const VALIDATE: &str = "/api/v1/configurations/validate";
    const CAPS: &[&str] = &[PROJECT_BINDING, "x-pilsner-step-output"];
    const PRIVATE: &str = "synthetic-private-workflow-value";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grants.json");
    let org = format!("workflow-values-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into(), "activity".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let worker = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    drop(store);
    let app = || application(open(), &path, &org, WORKSPACE);
    let hub = app();
    let (header, steps) = NAMED_VALUES_FLOW.split_once("  - id: choose\n").unwrap();
    let (producer, consumer) = steps.split_once("  - id: work\n").unwrap();
    let invalid = [
        NAMED_VALUES_FLOW.replace(
            "paseo.inputs.target ?? steps.choose.outputs.name",
            "values.label",
        ),
        NAMED_VALUES_FLOW.replace("values.selected", "values.unknown"),
        NAMED_VALUES_FLOW.replace("'${{ values.selected }}'", "42"),
        NAMED_VALUES_FLOW.replace("Choose a fixture destination", "${{ values.label }}"),
        NAMED_VALUES_FLOW.replace(
            "paseo.inputs.skip != true && paseo.inputs.target == null",
            "values.show",
        ),
        format!("{header}  - id: work\n{consumer}  - id: choose\n{producer}"),
        NAMED_VALUES_FLOW.replacen("agent: default", "agent: '${{ values.label }}'", 1),
    ];
    for route in [VALIDATE, INSTALL] {
        for flow in &invalid {
            let (status, problem) = request(&hub, route, &configure, Some(bundle(HUB, flow))).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        }
    }
    let revision = install_reply(
        request(
            &hub,
            INSTALL,
            &configure,
            Some(bundle(HUB, NAMED_VALUES_FLOW)),
        )
        .await,
        1,
    );
    let run = |key, input| {
        let mut body = manual(&revision["versionId"], key);
        body["input"] = input;
        body
    };
    assert!(claim_with(&hub, &worker, CAPS).await.is_none());
    let from_output = run("value-from-output", json!({}));
    let admitted = request(&hub, MANUAL, &dispatch, Some(from_output.clone())).await;
    assert_eq!(admitted.0, StatusCode::OK, "{:?}", admitted.1);
    assert_eq!(admitted.1["workflowStatus"], "running");
    let producer = claim_with(&hub, &worker, CAPS).await.unwrap();
    assert_eq!(producer.prompt, "Choose a fixture destination");
    assert!(producer.output_schema.is_some());
    assert!(claim_with(&hub, &worker, CAPS).await.is_none());
    let completion = json!({
        "lease_token":producer.lease_token,"status":"succeeded","output":{"name":PRIVATE},
    });
    assert_eq!(
        worker_report(&hub, &worker, &producer.run_id, completion.clone()).await,
        StatusCode::NO_CONTENT
    );
    drop(hub);

    let hub = app();
    assert_eq!(
        request(&hub, MANUAL, &dispatch, Some(from_output.clone())).await,
        admitted
    );
    assert_eq!(
        worker_report(&hub, &worker, &producer.run_id, completion).await,
        StatusCode::NO_CONTENT
    );
    let consumer = claim_with(&hub, &worker, CAPS).await.unwrap();
    assert_ne!(consumer.run_id, producer.run_id);
    let id = admitted.1["triggerRunId"].as_str().unwrap();
    assert!(stored(id).is_none());
    assert_eq!(consumer.prompt, format!("Review {PRIVATE}."));
    assert!(consumer.output_schema.is_none());
    assert_eq!(
        report(&hub, &worker, &consumer, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    let completed = request(&hub, MANUAL, &dispatch, Some(from_output.clone())).await;
    assert_eq!(completed.0, StatusCode::OK, "{:?}", completed.1);
    same_sequence_receipt(&completed.1, &admitted.1);
    assert_eq!(completed.1["workflowStatus"], "succeeded");
    assert!(!completed.1.to_string().contains(PRIVATE));
    assert_eq!(
        serde_json::from_str::<Value>(&stored(id).unwrap()).unwrap(),
        json!({"show":true,"selected":PRIVATE,"label":PRIVATE})
    );
    let detail = format!(
        "/v1/organizations/{org}/activity/runs/{}",
        completed.1["triggerRunId"].as_str().unwrap()
    );
    let public = hub
        .clone()
        .oneshot(
            Request::get(detail)
                .header(header::AUTHORIZATION, format!("Bearer {configure}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(public.status(), StatusCode::OK);
    let detail: Value =
        serde_json::from_slice(&to_bytes(public.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(detail["status"], "succeeded");
    assert!(!detail.to_string().contains(PRIVATE));
    drop(hub);

    let hub = app();
    assert_eq!(
        request(&hub, MANUAL, &dispatch, Some(from_output)).await,
        completed
    );
    assert!(claim_with(&hub, &worker, CAPS).await.is_none());

    let from_input = run("value-from-input", json!({"target":"manual-target"}));
    let admitted = request(&hub, MANUAL, &dispatch, Some(from_input.clone())).await;
    assert_eq!(admitted.0, StatusCode::OK, "{:?}", admitted.1);
    let consumer = claim_with(&hub, &worker, CAPS).await.unwrap();
    assert_eq!(consumer.prompt, "Review manual-target.");
    assert!(consumer.output_schema.is_none());
    assert_eq!(
        report(&hub, &worker, &consumer, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    let done = request(&hub, MANUAL, &dispatch, Some(from_input)).await;
    same_sequence_receipt(&done.1, &admitted.1);
    assert_eq!(done.1["workflowStatus"], "succeeded");

    // Neither step reads any value after the first false term. Even then, final
    // composition evaluates all declarations before marking the run complete.
    for (key, input, status) in [
        (
            "skip-with-value",
            json!({"skip":true,"target":"all-skip-target"}),
            "succeeded",
        ),
        ("skip-without-value", json!({"skip":true}), "failed"),
    ] {
        let body = run(key, input);
        let result = request(&hub, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(result.0, StatusCode::OK, "{:?}", result.1);
        assert_eq!(result.1["workflowStatus"], status);
        let saved = stored(result.1["triggerRunId"].as_str().unwrap());
        if status == "succeeded" {
            assert_eq!(
                serde_json::from_str::<Value>(&saved.unwrap()).unwrap(),
                json!({"show":false,"selected":"all-skip-target","label":"all-skip-target"})
            );
        } else {
            assert!(saved.is_none());
        }
        assert!(claim_with(&hub, &worker, CAPS).await.is_none());
        let reopened = app();
        assert_eq!(
            request(&reopened, MANUAL, &dispatch, Some(body)).await,
            result
        );
        assert!(claim_with(&reopened, &worker, CAPS).await.is_none());
    }
    let first = FLOW
        .replace(
            "on: manual.run",
            "on: manual.run\nvalues:\n  text: \"'First prompt'\"",
        )
        .replace("Revision one fixture", "Run ${{ values.text }}");
    let revision = install_reply(
        request(&hub, INSTALL, &configure, Some(bundle(HUB, &first))).await,
        2,
    );
    let body = manual(&revision["versionId"], "value-first-prompt");
    let accepted = request(&hub, MANUAL, &dispatch, Some(body.clone())).await;
    assert_eq!(accepted.1["workflowStatus"], "running");
    let job = claim_with(&hub, &worker, CAPS).await.unwrap();
    assert_eq!(job.prompt, "Run First prompt");
    assert_eq!(
        report(&hub, &worker, &job, "succeeded").await,
        StatusCode::NO_CONTENT
    );
    let done = request(&app(), MANUAL, &dispatch, Some(body)).await;
    same_sequence_receipt(&done.1, &accepted.1);
    assert_eq!(done.1["workflowStatus"], "succeeded");

    let inline = FLOW
        .replace(
            "on: manual.run",
            "on: manual.run\ninputs:\n  label: {type: string}",
        )
        .replace(
            "Revision one fixture",
            r#"'Run ${{ paseo.inputs.label ?? "default" }}'"#,
        );
    let revision = install_reply(
        request(&hub, INSTALL, &configure, Some(bundle(HUB, &inline))).await,
        3,
    );
    for (key, input, expected) in [
        ("inline-default", json!({}), "Run default"),
        (
            "inline-override",
            json!({"label":"${{ unknown }}"}),
            "Run ${{ unknown }}",
        ),
    ] {
        let mut body = manual(&revision["versionId"], key);
        body["input"] = input;
        let accepted = request(&hub, MANUAL, &dispatch, Some(body.clone())).await;
        assert_eq!(accepted.0, StatusCode::OK, "{:?}", accepted.1);
        assert_eq!(accepted.1["workflowStatus"], "running");
        let reopened = app();
        let job = claim_with(&reopened, &worker, CAPS).await.unwrap();
        assert_eq!(job.prompt, expected);
        assert_eq!(
            report(&reopened, &worker, &job, "succeeded").await,
            StatusCode::NO_CONTENT
        );
        let done = request(&app(), MANUAL, &dispatch, Some(body)).await;
        same_sequence_receipt(&done.1, &accepted.1);
        assert_eq!(done.1["workflowStatus"], "succeeded");
        assert!(stored(done.1["triggerRunId"].as_str().unwrap()).is_none());
        assert!(claim_with(&reopened, &worker, CAPS).await.is_none());
    }
}

#[tokio::test]
async fn sqlite_project_workflow_values_evaluate_and_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workflow-values.sqlite");
    assert_manual_workflow_values(
        || Store::open(&path, BOOTSTRAP).unwrap(),
        |id| {
            rusqlite::Connection::open(&path)
                .unwrap()
                .query_row(READ_FINAL_VALUES, [id], |row| row.get(0))
                .unwrap()
        },
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_project_workflow_values_evaluate_and_replay() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_manual_workflow_values(
        || Store::open_postgres(&dsn, BOOTSTRAP).unwrap(),
        |id| {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        postgres::Client::connect(&dsn, postgres::NoTls)
                            .unwrap()
                            .query_one(READ_FINAL_VALUES, &[&id])
                            .unwrap()
                            .get(0)
                    })
                    .join()
                    .unwrap()
            })
        },
    )
    .await;
}

async fn execution_rpc(
    app: &Router,
    path: &str,
    token: &str,
    id: u64,
    method: &str,
    params: Value,
) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post(path)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .header("mcp-protocol-version", "2025-03-26")
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 64 * 1024).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if parts.status.is_success() {
        assert_eq!(value["jsonrpc"], "2.0");
        assert_eq!(value["id"], id);
    }
    (parts.status, value)
}

async fn execute_finish(
    app: &Router,
    path: &str,
    token: &str,
    id: u64,
    args: Value,
) -> (StatusCode, Value) {
    execution_rpc(
        app,
        path,
        token,
        id,
        "tools/call",
        json!({"name":"finish_execution","arguments":args}),
    )
    .await
}

fn execution_access(job: &Value) -> (&str, &str) {
    let run = job["run_id"].as_str().unwrap();
    let access = job["execution_mcp"]
        .as_object()
        .expect("missing job MCP capability");
    assert_eq!(access.len(), 2);
    let path = access["path"].as_str().unwrap();
    assert_eq!(path, format!("/agent-executions/{run}/mcp"));
    let token = access["token"].as_str().expect("missing MCP token");
    assert!(!token.is_empty() && token != job["lease_token"].as_str().unwrap());
    (path, token)
}

fn execution_result(call: (StatusCode, Value), error: bool) {
    assert_eq!(call.0, StatusCode::OK);
    let result = call.1["result"]
        .as_object()
        .expect("missing MCP tool result");
    assert_eq!(
        result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        error
    );
    assert!(result.get("content").and_then(Value::as_array).is_some());
}

async fn assert_execution_mcp(open: impl Fn() -> Store) {
    const BASE: &[&str] = &[PROJECT_BINDING, "x-pilsner-step-output"];
    const CAPS: &[&str] = &[
        PROJECT_BINDING,
        "x-pilsner-step-output",
        "x-pilsner-execution-mcp",
    ];
    const PRIVATE: &str = "private-execution-output-fixture";
    const REMOVED_WORKSPACE: &str = "ws_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let temp = tempfile::tempdir().unwrap();
    let grants = temp.path().join("execution-grants.json");
    let org = format!("execution-mcp-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let configure = store
        .issue_key(&org, vec!["configure".into(), "activity".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let worker = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let hub = format!("{HUB}  reviewer: {{provider: codex, model: fixture-review-model}}\n");
    let flow = TYPED_SEQUENCE.replace(
        "  - id: review\n    environment: runner\n    agent: default",
        "  - id: review\n    environment: runner\n    agent: reviewer",
    );
    let first_app = application(store, &grants, &org, WORKSPACE);
    let revision = install_reply(
        request(&first_app, INSTALL, &configure, Some(bundle(&hub, &flow))).await,
        1,
    );
    assert!(claim_json(&first_app, &worker, CAPS).await.is_null());

    let baseline = manual(&revision["versionId"], "execution-mcp-without-capability");
    assert_eq!(
        request(&first_app, MANUAL, &dispatch, Some(baseline.clone()))
            .await
            .0,
        StatusCode::OK
    );
    let ordinary = claim_json(&first_app, &worker, BASE).await;
    assert!(ordinary.get("execution_mcp").is_none_or(Value::is_null));
    assert_eq!(
        worker_report(
            &first_app,
            &worker,
            ordinary["run_id"].as_str().unwrap(),
            json!({"lease_token":ordinary["lease_token"],"status":"failed"})
        )
        .await,
        StatusCode::NO_CONTENT,
    );

    let run = manual(&revision["versionId"], "execution-mcp-finish");
    let accepted = request(&first_app, MANUAL, &dispatch, Some(run.clone())).await;
    assert_eq!(accepted.0, StatusCode::OK);
    assert_eq!(accepted.1["workflowStatus"], "running");
    let producer = claim_json(&first_app, &worker, CAPS).await;
    let (path, token) = execution_access(&producer);
    let initialize = execution_rpc(
        &first_app,
        path,
        token,
        1,
        "initialize",
        json!({"protocolVersion":"2025-03-26","capabilities":{},
               "clientInfo":{"name":"synthetic-hub-fixture","version":"1"}}),
    )
    .await;
    assert_eq!(initialize.0, StatusCode::OK);
    assert_eq!(initialize.1["result"]["protocolVersion"], "2025-03-26");
    assert!(initialize.1["result"]["capabilities"]["tools"].is_object());
    let listed = execution_rpc(&first_app, path, token, 2, "tools/list", json!({})).await;
    assert_eq!(listed.0, StatusCode::OK);
    let [tool] = listed.1["result"]["tools"].as_array().unwrap().as_slice() else {
        panic!("the execution capability must expose only its completion tool");
    };
    assert_eq!(tool["name"], "finish_execution");
    let mut output_schema = producer["output_schema"].clone();
    output_schema["$id"] = json!("urn:paseo:hub:finish-execution-output");
    assert_eq!(
        tool["inputSchema"],
        json!({"type":"object","additionalProperties":false,
        "required":["output"],"properties":{"output":output_schema}})
    );

    let valid = json!({"output":{"repo":PRIVATE,"detail":{"count":3}}});
    for wrong in [&worker.token, producer["lease_token"].as_str().unwrap()] {
        assert_eq!(
            execute_finish(&first_app, path, wrong, 3, valid.clone())
                .await
                .0,
            StatusCode::UNAUTHORIZED,
        );
    }
    let wrong_path = format!(
        "/agent-executions/{}/mcp",
        ordinary["run_id"].as_str().unwrap()
    );
    assert_eq!(
        execute_finish(&first_app, &wrong_path, token, 4, valid.clone())
            .await
            .0,
        StatusCode::UNAUTHORIZED,
    );
    for (id, bad) in [
        (5, json!({})),
        (6, json!({"output":{"repo":7,"detail":{"count":3}}})),
    ] {
        execution_result(execute_finish(&first_app, path, token, id, bad).await, true);
        assert!(claim_json(&first_app, &worker, CAPS).await.is_null());
        let still_running = request(&first_app, MANUAL, &dispatch, Some(run.clone())).await;
        same_sequence_receipt(&still_running.1, &accepted.1);
        assert_eq!(still_running.1["workflowStatus"], "running");
    }

    execution_result(
        execute_finish(&first_app, path, token, 7, valid.clone()).await,
        false,
    );
    drop(first_app);
    let reopened = application(open(), &grants, &org, WORKSPACE);
    execution_result(
        execute_finish(&reopened, path, token, 8, valid.clone()).await,
        false,
    );
    execution_result(
        execute_finish(
            &reopened,
            path,
            token,
            9,
            json!({"output":{"repo":"changed","detail":{"count":3}}}),
        )
        .await,
        true,
    );
    let final_job = claim_json(&reopened, &worker, CAPS).await;
    assert_eq!(final_job["prompt"], format!("Review {PRIVATE} count=3"));
    assert_eq!(final_job["agent"]["model"], "fixture-review-model");
    let (final_path, final_token) = execution_access(&final_job);
    assert_ne!(token, final_token);
    assert_eq!(
        execute_finish(&reopened, final_path, token, 10, json!({}))
            .await
            .0,
        StatusCode::UNAUTHORIZED,
    );
    assert!(claim_json(&reopened, &worker, CAPS).await.is_null());
    let list = execution_rpc(
        &reopened,
        final_path,
        final_token,
        11,
        "tools/list",
        json!({}),
    )
    .await;
    assert_eq!(list.0, StatusCode::OK);
    assert_eq!(
        list.1["result"]["tools"][0]["inputSchema"]["type"],
        "object"
    );
    assert!(list.1["result"]["tools"][0]["inputSchema"]["properties"]["output"].is_null());

    execution_result(
        execute_finish(&reopened, final_path, final_token, 12, json!({})).await,
        false,
    );
    assert!(claim_json(&reopened, &worker, CAPS).await.is_null());

    let completed = request(&reopened, MANUAL, &dispatch, Some(run)).await;
    assert_eq!(completed.0, StatusCode::OK);
    same_sequence_receipt(&completed.1, &accepted.1);
    assert_eq!(completed.1["workflowStatus"], "succeeded");
    let summary = serde_json::to_string(&open().activity(&org, 30, 0, None).unwrap()).unwrap();
    assert!(summary.contains(completed.1["triggerRunId"].as_str().unwrap()));
    let detail_path = format!(
        "/v1/organizations/{org}/activity/runs/{}",
        completed.1["triggerRunId"].as_str().unwrap()
    );
    let response = reopened
        .clone()
        .oneshot(
            Request::get(detail_path)
                .header(header::AUTHORIZATION, format!("Bearer {configure}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let detail: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(detail["status"], "succeeded");
    let detail = detail.to_string();
    for projection in [&summary, &detail, &completed.1.to_string()] {
        for secret in [PRIVATE, token, final_token, "execution_mcp"] {
            assert!(!projection.contains(secret));
        }
    }

    let interrupted = manual(&revision["versionId"], "finish-after-grant-loss");
    let admitted = request(&reopened, MANUAL, &dispatch, Some(interrupted.clone())).await;
    assert_eq!(admitted.0, StatusCode::OK);
    let job = claim_json(&reopened, &worker, CAPS).await;
    let (grant_path, grant_token) = execution_access(&job);
    let ungranted = application(open(), &grants, &org, REMOVED_WORKSPACE);
    let denied = execute_finish(&ungranted, grant_path, grant_token, 13, valid.clone()).await;
    if denied.0.is_success() {
        execution_result(denied, true);
    } else {
        assert!(matches!(
            denied.0,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::CONFLICT
        ));
    }
    let restored = application(open(), &grants, &org, WORKSPACE);
    let failed = request(&restored, MANUAL, &dispatch, Some(interrupted.clone())).await;
    assert_eq!(failed.0, StatusCode::OK);
    same_sequence_receipt(&failed.1, &admitted.1);
    assert_eq!(failed.1["workflowStatus"], "failed");
    let replay = execute_finish(&restored, grant_path, grant_token, 14, valid).await;
    if replay.0.is_success() {
        execution_result(replay, true);
    } else {
        assert!(!replay.0.is_server_error());
    }
    assert!(claim_json(&restored, &worker, CAPS).await.is_null());
    assert_eq!(
        request(&restored, MANUAL, &dispatch, Some(interrupted)).await,
        failed
    );

    standalone_catalog(&restored, &worker).await;
    let standalone = request(
        &restored,
        "/api/v1/triggers/install",
        &configure,
        Some(json!({"yaml":STANDALONE})),
    )
    .await;
    assert_eq!(standalone.0, StatusCode::CREATED);
    let deployed = request(
        &restored,
        MANUAL,
        &dispatch,
        Some(manual(
            &standalone.1["revisionId"],
            "no-execution-mcp-for-standalone",
        )),
    )
    .await;
    assert_eq!(deployed.0, StatusCode::OK);
    let standalone_job = claim_json(&restored, &worker, CAPS).await;
    assert_eq!(standalone_job["prompt"], "Standalone fixture");
    assert!(
        standalone_job
            .get("execution_mcp")
            .is_none_or(Value::is_null)
    );
}

#[tokio::test]
async fn sqlite_execution_mcp_finishes_scoped_sequence_steps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("execution-mcp.sqlite");
    assert_execution_mcp(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_execution_mcp_finishes_scoped_sequence_steps() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_execution_mcp(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

async fn assert_session_mcp(open: impl Fn() -> Store) {
    const CAPS: &[&str] = &[
        PROJECT_BINDING,
        "x-pilsner-step-output",
        "x-pilsner-session-mcp",
    ];
    let temp = tempfile::tempdir().unwrap();
    let grants = temp.path().join("session-grants.json");
    let org = format!("session-mcp-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, &org).unwrap();
    let config = store
        .issue_key(&org, vec!["configure".into()])
        .unwrap()
        .token;
    let dispatch = store
        .issue_key(&org, vec!["runs:dispatch".into()])
        .unwrap()
        .token;
    let worker = store
        .enroll(&org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let app = application(store, &grants, &org, WORKSPACE);
    let revision = install_reply(
        request(&app, INSTALL, &config, Some(bundle(HUB, TYPED_SEQUENCE))).await,
        1,
    );
    assert!(claim_json(&app, &worker, CAPS).await.is_null());
    let first_run = manual(&revision["versionId"], "session-first");
    let second_run = manual(&revision["versionId"], "session-second");
    for run in [&first_run, &second_run] {
        assert_eq!(
            request(&app, MANUAL, &dispatch, Some(run.clone())).await.0,
            StatusCode::OK
        );
    }
    let job = claim_json(&app, &worker, CAPS).await;
    let other = claim_json(&app, &worker, CAPS).await;
    let execution = job["run_id"].as_str().unwrap();
    let other_execution = other["run_id"].as_str().unwrap();
    let path = job["session_mcp"]["path"].as_str().unwrap();
    let token = job["session_mcp"]["token"].as_str().unwrap();
    let other_path = other["session_mcp"]["path"].as_str().unwrap();
    let other_token = other["session_mcp"]["token"].as_str().unwrap();
    let session = path
        .strip_prefix("/agent-sessions/")
        .unwrap()
        .strip_suffix("/mcp")
        .unwrap();
    assert!(uuid::Uuid::parse_str(session).is_ok());
    assert_ne!(session, execution);
    assert_ne!(other_path, path);
    assert_ne!(other_token, token);
    assert!(job.get("execution_mcp").is_none());
    assert!(
        job["prompt"]
            .as_str()
            .unwrap()
            .ends_with(&format!("Hub execution ID: {execution}"))
    );
    assert!(!job["prompt"].as_str().unwrap().contains(token));
    for method in [Method::GET, Method::DELETE] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers()[header::ALLOW], "POST");
    }

    let hello = execution_rpc(
        &app,
        path,
        token,
        1,
        "initialize",
        json!({"protocolVersion":"2025-03-26","capabilities":{},
               "clientInfo":{"name":"synthetic-session","version":"1"}}),
    )
    .await;
    assert_eq!(hello.0, StatusCode::OK);
    assert_eq!(
        hello.1["result"]["serverInfo"]["name"],
        "pilsner-hub-session"
    );

    let discovered = execution_rpc(&app, path, token, 2, "tools/list", json!({})).await;
    assert_eq!(discovered.0, StatusCode::OK);
    let [tool] = discovered.1["result"]["tools"]
        .as_array()
        .unwrap()
        .as_slice()
    else {
        panic!("the session must expose only its granted tool");
    };
    assert_eq!(tool["name"], "finish_execution");
    let mut output_schema = job["output_schema"].clone();
    output_schema["$id"] = json!("urn:paseo:hub:finish-execution-output");
    assert_eq!(
        tool["inputSchema"],
        json!({
            "type":"object","additionalProperties":false,"required":["output","executionId"],
            "properties":{"output":output_schema,"executionId":{"type":"string","format":"uuid",
                "description":"Execution ID supplied with the request prompt."}},
        })
    );

    let output = json!({"repo":"session-scoped","detail":{"count":3}});
    let valid = json!({"executionId":execution,"output":output});
    let legacy_path = format!("/agent-executions/{execution}/mcp");
    for (path, bearer) in [
        (path, worker.token.as_str()),
        (path, job["lease_token"].as_str().unwrap()),
        (other_path, token),
        (legacy_path.as_str(), token),
    ] {
        assert_eq!(
            execute_finish(&app, path, bearer, 3, valid.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    for (id, args) in [
        (4, json!({"output":output})),
        (5, json!({"executionId":"invalid","output":output})),
        (6, json!({"executionId":other_execution,"output":output})),
        (
            7,
            json!({"executionId":execution,"output":output,"other":true}),
        ),
        (8, json!({"executionId":execution,"output":{"repo":7}})),
    ] {
        execution_result(execute_finish(&app, path, token, id, args).await, true);
    }
    assert!(claim_json(&app, &worker, CAPS).await.is_null());
    execution_result(
        execute_finish(&app, path, token, 9, valid.clone()).await,
        false,
    );

    // A lost HTTP acknowledgement is safe to retry even after Hub restarts.
    drop(app);
    let reopened = application(open(), &grants, &org, WORKSPACE);
    execution_result(
        execute_finish(&reopened, path, token, 10, valid.clone()).await,
        false,
    );
    execution_result(
        execute_finish(
            &reopened,
            path,
            token,
            11,
            json!({"executionId":execution,"output":{"repo":"changed","detail":{"count":3}}}),
        )
        .await,
        true,
    );
    assert_eq!(
        execution_rpc(&reopened, path, token, 12, "tools/list", json!({}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let successor = claim_json(&reopened, &worker, CAPS).await;
    let successor_id = successor["run_id"].as_str().unwrap();
    assert_ne!(successor["session_mcp"]["path"], job["session_mcp"]["path"]);
    execution_result(
        execute_finish(
            &reopened,
            path,
            token,
            13,
            json!({"executionId":successor_id}),
        )
        .await,
        true,
    );

    // Revoking an operator project binding blocks discovery and terminalizes the job.
    let ungranted = application(open(), &grants, &org, "ws_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    assert_eq!(
        execution_rpc(
            &ungranted,
            other_path,
            other_token,
            14,
            "tools/list",
            json!({})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let restored = application(open(), &grants, &org, WORKSPACE);
    let denied = request(&restored, MANUAL, &dispatch, Some(second_run)).await;
    assert_eq!(denied.1["workflowStatus"], "failed");

    open().revoke_worker(&org, &worker.id).unwrap();
    assert_eq!(
        execute_finish(
            &restored,
            successor["session_mcp"]["path"].as_str().unwrap(),
            successor["session_mcp"]["token"].as_str().unwrap(),
            15,
            json!({"executionId":successor_id})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn sqlite_session_mcp_binds_discovery_completion_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session-mcp.sqlite");
    assert_session_mcp(|| Store::open(&path, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_session_mcp_binds_discovery_completion_and_recovery() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    assert_session_mcp(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
async fn sqlite_project_configuration_checks_all_reachable_worker_launch_choices() {
    const VALIDATE: &str = "/api/v1/configurations/validate";
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("contracts.sqlite");
    let grants = dir.path().join("grants.json");
    let open = || Store::open(&db, BOOTSTRAP).unwrap();
    let store = open();
    let org = "launch-contract";
    store.create_org(org, "Fixture").unwrap();
    store.create_org("foreign", "Foreign fixture").unwrap();
    let configure = store
        .issue_key(org, vec!["configure".into()])
        .unwrap()
        .token;
    let enrolled = store
        .enroll(org, "primary", [WORKSPACE.into()].into())
        .unwrap();
    let foreign = store
        .enroll("foreign", "primary", [WORKSPACE.into()].into())
        .unwrap();
    let app = application(store, &grants, org, WORKSPACE);
    let hub =
        format!("{HUB}    model: fixture-v1\n  reviewer: {{provider: codex, model: fixture-v2}}\n");
    let flow = FLOW.replace("max_runtime: 1h\n", "max_runtime: 1h\ninputs:\n  choice: {type: string, required: true, choices: [default, reviewer]}\n")
        .replace("agent: default", "agent: ${{ paseo.inputs.choice }}");
    let linked = bundle(&hub, &flow);
    async fn send(
        app: &Router,
        path: &str,
        bearer: &str,
        body: &Value,
        strict: bool,
    ) -> (StatusCode, Value) {
        let mut request = Request::post(path)
            .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
            .header(header::CONTENT_TYPE, "application/json");
        if strict {
            request = request.header("x-pilsner-validate-launch-contract", "1");
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let body = to_bytes(body, 65_536).await.unwrap();
        (
            parts.status,
            serde_json::from_slice(&body).unwrap_or(Value::Null),
        )
    }
    let publish = format!("/v1/workers/{}/launch-contract", enrolled.id);
    let report = |workspace: &str, cwd: &str, models: &[&str]| {
        json!([{
            "workspace":workspace,"cwd":cwd,"agents":models.iter().map(|model|
                json!({"provider":"codex","model":model})).collect::<Vec<_>>(),
        }])
    };
    let limited = report(WORKSPACE, "/workspace/payments", &["fixture-v1"]);
    assert_eq!(
        send(&app, &publish, &foreign.token, &limited, false)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&app, &publish, &configure, &limited, false).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            &publish,
            &enrolled.token,
            &report("ungranted", "/workspace/payments", &["fixture-v1"]),
            false
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(&app, VALIDATE, &configure, &linked, false).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, VALIDATE, &configure, &linked, true).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(&app, &publish, &enrolled.token, &limited, false)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    for endpoint in [VALIDATE, INSTALL] {
        let result = send(&app, endpoint, &configure, &linked, false).await;
        assert_eq!(result.0, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(result.1["code"], "unsupported_agent_launch");
        assert_eq!(result.1["issues"][0]["path"], json!(["steps", 0, "agent"]));
    }
    let models = ["fixture-v1", "fixture-v2"];
    assert_eq!(
        send(
            &app,
            &publish,
            &enrolled.token,
            &report(WORKSPACE, "/wrong/path", &models),
            false
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(&app, VALIDATE, &configure, &linked, true).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &app,
            &publish,
            &enrolled.token,
            &report(WORKSPACE, "/workspace/payments", &models),
            false
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(&app, VALIDATE, &configure, &linked, true).await.0,
        StatusCode::OK
    );
    let installed = send(&app, INSTALL, &configure, &linked, true).await;
    assert_eq!(installed.0, StatusCode::CREATED);
    assert_eq!(installed.1["version"], 1);
    let reopened = application(open(), &grants, org, WORKSPACE);
    assert_eq!(
        send(&reopened, VALIDATE, &configure, &linked, true).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(&reopened, VALIDATE, &configure, &linked, false)
            .await
            .0,
        StatusCode::OK
    );
}
