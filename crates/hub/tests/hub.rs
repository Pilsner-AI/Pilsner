use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use hmac::{Hmac, KeyInit, Mac};
use pilsner_hub::{
    http::{AppState, GitHubIngress, router},
    model::{Event, Trigger},
    store::{Fault, LEASE_MS, Report, Store, now_ms},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const ADMIN: &str = "test-admin-credential-never-use-for-production";
const GITHUB_SIGNING: &[u8] = b"fake GitHub key for tests";
const WORKSPACE: &str = "integration-workspace";

const TRIGGER: &str = "name: check\non:\n  manual.run: {}\n  webhook.received: {}\n  github.issue_created:\n    connection: github\n    filters:\n      repo: example/repo\n      from_users: [alice]\nrun:\n  target:\n    workspace: integration-workspace\n  agent:\n    provider: fixture\n  prompt: Inspect the event.\n  max_runtime: 10m\n";

fn init() -> (TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(&directory.path().join("hub.sqlite"), ADMIN).unwrap();
    store.create_org("demo", "Demo").unwrap();
    (directory, store)
}

fn app(store: Store) -> Router {
    router(AppState {
        store,
        integration: Some(GitHubIngress {
            org: "demo".into(),
            connection: "github".into(),
            secret: GITHUB_SIGNING.to_vec(),
        }),
    })
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    auth: Option<&str>,
    body: String,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(auth) = auth {
        request = request.header(header::AUTHORIZATION, format!("Bearer {auth}"));
    }
    for (key, value) in headers {
        request = request.header(*key, *value);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let status = response.status();
    let raw = to_bytes(response.into_body(), 1_048_576).await.unwrap();
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

async fn launch_choices(app: &Router, worker: &pilsner_hub::store::NewCredential) {
    let (status, _) = send(app, Method::POST, &format!("/v1/workers/{}/launch-catalog", worker.id), Some(&worker.token),
        json!([{"workspace":WORKSPACE,"providers":[{"id":"fixture","models":{"fixture-model":["deep"]},"default_model":"fixture-model","modes":["default"]}]}]).to_string(),
        &[("content-type","application/json")]).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn trigger_agent_choices_require_connected_workspace_except_unchanged_dashboard_edits() {
    let (_directory, store) = init();
    let worker = store
        .enroll("demo", "catalog", [WORKSPACE.into()].into())
        .unwrap();
    let app = app(store.clone());
    let base = "/v1/organizations/demo/triggers/check";
    let choices = format!("/v1/organizations/demo/trigger-launch-choices/{WORKSPACE}");
    let edit = |yaml: String, version| {
        let app = app.clone();
        async move {
            send(
                &app,
                Method::PUT,
                base,
                Some(ADMIN),
                yaml,
                &[("if-match", version)],
            )
            .await
        }
    };
    assert_eq!(
        edit(TRIGGER.into(), "0").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(&app, Method::GET, &choices, Some(ADMIN), String::new(), &[])
            .await
            .1["online"],
        false
    );
    launch_choices(&app, &worker).await;
    let selected = TRIGGER.replace("    provider: fixture", "    provider: fixture\n    model: fixture-model\n    mode: default\n    thinkingOptionId: deep");
    assert_eq!(edit(selected.clone(), "0").await.0, StatusCode::OK);
    let (status, catalog) =
        send(&app, Method::GET, &choices, Some(ADMIN), String::new(), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        catalog["catalogs"][0]["providers"][0]["models"]["fixture-model"],
        json!(["deep"])
    );
    for (bad, good) in [
        ("wrong-model", "fixture-model"),
        ("wrong-mode", "mode: default"),
        ("wrong-thinking", "thinkingOptionId: deep"),
    ] {
        let bad_document = if let Some((field, _)) = good.split_once(": ") {
            selected.replace(good, &format!("{field}: {bad}"))
        } else {
            selected.replace(good, bad)
        };
        let (status, problem) = edit(bad_document, "1").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
    }
    store.revoke_worker("demo", &worker.id).unwrap();
    let revised = selected.replace("Inspect the event.", "Review the event.");
    assert_eq!(edit(revised.clone(), "1").await.0, StatusCode::OK);
    assert_eq!(
        edit(revised.replace("mode: default", "mode: changed"), "2")
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let validator = store
        .issue_key("demo", vec!["configuration:validate".into()])
        .unwrap();
    let (status, body) = send(
        &app,
        Method::POST,
        "/api/v1/triggers/validate",
        Some(&validator.token),
        json!({"yaml":revised}).to_string(),
        &[("content-type", "application/json")],
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["issues"][0]["path"],
        json!(["run", "target", "workspace"])
    );
}

#[tokio::test]
async fn public_trigger_validation_resolves_native_connection_in_the_callers_org() {
    let (_directory, store) = init();
    store.create_org("other", "Other").unwrap();
    let demo = store
        .issue_key("demo", vec!["configure".into()])
        .unwrap()
        .token;
    let other = store
        .issue_key("other", vec!["configure".into()])
        .unwrap()
        .token;
    let app = app(store.clone());
    for org in ["demo", "other"] {
        let worker = store
            .enroll(org, "catalog", [WORKSPACE.into()].into())
            .unwrap();
        launch_choices(&app, &worker).await;
    }
    let path = "/api/v1/triggers/validate";
    let check = |key: String, yaml: String| {
        let app = app.clone();
        async move {
            send(
                &app,
                Method::POST,
                path,
                Some(&key),
                json!({"yaml":yaml}).to_string(),
                &[
                    ("content-type", "application/json"),
                    ("x-request-id", "connection-fixture"),
                ],
            )
            .await
        }
    };
    let (status, _) = check(demo.clone(), TRIGGER.into()).await;
    assert_eq!(status, StatusCode::OK);
    let wrong = TRIGGER.replace("connection: github", "connection: not-configured");
    let (status, unknown) = check(demo.clone(), wrong).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, denied) = check(other.clone(), TRIGGER.into()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(denied, unknown);
    assert_eq!(denied["code"], "invalid_trigger");
    assert_eq!(denied["requestId"], "connection-fixture");
    assert_eq!(
        denied["issues"][0]["path"],
        json!(["on", "github.issue_created", "connection"])
    );
    assert!(
        !denied
            .to_string()
            .contains(std::str::from_utf8(GITHUB_SIGNING).unwrap())
    );
    assert!(!denied.to_string().contains(&other));

    let wrong_provider = TRIGGER
        .replace("github.issue_created", "slack.mention")
        .replace("      repo: example/repo", "      workspace: fixture");
    let (status, body) = check(demo.clone(), wrong_provider).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body["issues"][0]["path"],
        json!(["on", "slack.mention", "connection"])
    );
    let implicit = TRIGGER.replace("    connection: github\n", "");
    let (status, _) = check(other, implicit).await;
    assert_eq!(status, StatusCode::OK);
    assert!(store.list_triggers("demo").unwrap().is_empty());
    assert!(store.list_triggers("other").unwrap().is_empty());
}

#[tokio::test]
async fn public_trigger_validation_uses_the_pinned_route_and_does_not_write() {
    let (directory, store) = init();
    store.create_org("other", "Other").unwrap();
    let configure = store.issue_key("demo", vec!["configure".into()]).unwrap();
    let foreign = store.issue_key("other", vec!["configure".into()]).unwrap();
    let unscoped = store.issue_key("demo", vec!["activity".into()]).unwrap();
    let revoked = store.issue_key("demo", vec!["configure".into()]).unwrap();
    store.revoke_key("demo", &revoked.id).unwrap();
    let worker = store
        .enroll("demo", "worker", [WORKSPACE.into()].into())
        .unwrap();
    // A same-name trigger in another organization must not affect validation.
    store
        .save_trigger("other", "check", TRIGGER, Some(0))
        .unwrap();
    let db = rusqlite::Connection::open(directory.path().join("hub.sqlite")).unwrap();
    let snapshot = || -> (i64, i64, i64, i64, i64, i64) {
        db.query_row(
            "SELECT (SELECT COUNT(*) FROM triggers), (SELECT COUNT(*) FROM trigger_revisions),
                    (SELECT COUNT(*) FROM runs), (SELECT COUNT(*) FROM audit),
                    (SELECT COUNT(*) FROM receipts), (SELECT COUNT(*) FROM reply_outbox)",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap()
    };
    let app = app(store.clone());
    launch_choices(&app, &worker).await;
    let foreign_worker = store
        .enroll("other", "catalog", [WORKSPACE.into()].into())
        .unwrap();
    // Publish live choices before comparing the validation's read-only behavior.
    launch_choices(&app, &foreign_worker).await;
    let baseline = snapshot();
    let call = |method: Method,
                token: Option<&str>,
                content_type: &'static str,
                request_id: Option<&'static str>,
                input: String| {
        let mut request = Request::builder()
            .method(method)
            .uri("/api/v1/triggers/validate")
            .header(header::CONTENT_TYPE, content_type);
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(id) = request_id {
            request = request.header("x-request-id", id);
        }
        app.clone()
            .oneshot(request.body(Body::from(input)).unwrap())
    };
    let document = json!({"yaml": TRIGGER}).to_string();
    let foreign_document =
        json!({"yaml": TRIGGER.replace("    connection: github\n", "")}).to_string();
    for (key, id, input) in [
        (&configure.token, Some("fixture-correlation"), &document),
        (&foreign.token, None, &foreign_document),
    ] {
        let response = call(
            Method::POST,
            Some(key),
            "application/json; charset=utf-8",
            id,
            input.clone(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let actual = response.headers()["x-request-id"].to_str().unwrap();
        match id {
            Some(id) => assert_eq!(actual, id),
            None => assert!(uuid::Uuid::parse_str(actual).is_ok()),
        }
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(body, json!({"name":"check","valid":true}));
    }

    let assert_problem = |response: axum::response::Response,
                          status: StatusCode,
                          code: &'static str| async move {
        assert_eq!(response.status(), status);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()["x-request-id"], "fixture-problem");
        if status == StatusCode::UNAUTHORIZED {
            assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
        }
        if status == StatusCode::METHOD_NOT_ALLOWED {
            assert_eq!(response.headers()[header::ALLOW], "POST");
        }
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(body["status"], status.as_u16());
        assert_eq!(body["code"], code);
        assert_eq!(body["requestId"], "fixture-problem");
        assert_eq!(
            body["type"],
            format!("https://paseo.sh/problems/{}", code.replace('_', "-"))
        );
        for field in ["title", "detail"] {
            assert!(!body[field].as_str().unwrap().is_empty());
        }
        if matches!(code, "invalid_request" | "invalid_trigger")
            && status != StatusCode::PAYLOAD_TOO_LARGE
        {
            assert!(body["issues"][0]["path"].is_array());
            assert!(!body["issues"][0]["message"].as_str().unwrap().is_empty());
        }
    };
    let id = Some("fixture-problem");
    let unknown = "f".repeat(64);
    for bad in [
        None,
        Some(unknown.as_str()),
        Some(ADMIN),
        Some(worker.token.as_str()),
        Some(revoked.token.as_str()),
    ] {
        assert_problem(
            call(Method::POST, bad, "application/json", id, "{".into())
                .await
                .unwrap(),
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        )
        .await;
    }
    assert_problem(
        call(
            Method::POST,
            Some(&unscoped.token),
            "application/json",
            id,
            document.clone(),
        )
        .await
        .unwrap(),
        StatusCode::FORBIDDEN,
        "insufficient_scope",
    )
    .await;
    let key = Some(configure.token.as_str());
    let invalid_recurrence = TRIGGER.replace("  manual.run: {}", "  schedule.tick:\n    recurrence: { rule: 'FREQ=SECONDLY', timezone: UTC, start: '2027-01-01T00:00:00' }");
    let unsupported_target = TRIGGER.replace(
        "    workspace: integration-workspace",
        "    daemon: daemon-demo\n    cwd: /tmp/demo",
    );
    for (content_type, input, status, code) in [
        (
            "text/plain",
            document.clone(),
            StatusCode::BAD_REQUEST,
            "invalid_json",
        ),
        (
            "application/json",
            "{".into(),
            StatusCode::BAD_REQUEST,
            "invalid_json",
        ),
        (
            "application/json",
            json!({"yaml": TRIGGER, "organization": "other"}).to_string(),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            "application/json",
            r#"{"yaml":"a","yaml":"b"}"#.into(),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            "application/json",
            json!({"yaml": 42}).to_string(),
            StatusCode::BAD_REQUEST,
            "invalid_request",
        ),
        (
            "application/json",
            json!({"yaml": invalid_recurrence}).to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_trigger",
        ),
        (
            "application/json",
            json!({"yaml": unsupported_target}).to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_trigger",
        ),
        (
            "application/json",
            json!({"yaml": "x".repeat(128 * 1024 + 1)}).to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_trigger",
        ),
        (
            "application/json",
            json!({"yaml": "x".repeat(256 * 1024)}).to_string(),
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request",
        ),
    ] {
        assert_problem(
            call(Method::POST, key, content_type, id, input)
                .await
                .unwrap(),
            status,
            code,
        )
        .await;
    }
    assert_problem(
        call(Method::GET, key, "application/json", id, document)
            .await
            .unwrap(),
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    )
    .await;
    assert_eq!(snapshot(), baseline);
}

#[tokio::test]
async fn activity_cursor_pages_are_scoped_filtered_and_stable_across_inserts() {
    let (directory, store) = init();
    store.create_org("other", "Other").unwrap();
    let token = store
        .issue_key("demo", vec!["activity".into()])
        .unwrap()
        .token;
    let foreign = store
        .issue_key("other", vec!["activity".into()])
        .unwrap()
        .token;
    let trigger = "name: brief\non:\n  manual.run: {}\nrun:\n  target: { workspace: fixture }\n  agent: { provider: fixture }\n  prompt: PRIVATE-PAGING-PROMPT\n";
    for org in ["demo", "other"] {
        store.save_trigger(org, "brief", trigger, Some(0)).unwrap();
    }
    let time = now_ms() - 1000;
    let db = rusqlite::Connection::open(directory.path().join("hub.sqlite")).unwrap();
    let emit = |org: &str, key: &str, source: &str, created: i64| {
        let mut event = Event::manual(None, "PRIVATE-PAGING-BODY".into(), Default::default());
        event.source = source.into();
        let receipt = store.ingest(org, None, key, event).unwrap();
        db.execute(
            "UPDATE receipts SET received_ms=?1 WHERE id=?2",
            (created, &receipt.receipt_id),
        )
        .unwrap();
        for id in &receipt.run_ids {
            db.execute("UPDATE runs SET created_ms=?1 WHERE id=?2", (created, id))
                .unwrap();
        }
        receipt
    };
    let mut ids =
        ["one", "two", "three"].map(|key| emit("demo", key, "manual.run", time).run_ids[0].clone());
    ids.sort();
    let mut events = ["orphan-one", "orphan-two"]
        .map(|key| emit("demo", key, "github.issue_created", time).receipt_id);
    events.sort();
    let oldest = emit("demo", "old", "manual.run", time - 2 * 86_400_000);
    emit("other", "hidden", "manual.run", time);
    emit("other", "hidden-event", "github.issue_created", time);
    let app = app(store.clone());
    let page = "/v1/organizations/demo/activity?view=runs&limit=1&provider=manual&trigger=brief&status=queued&range=24h";
    let app_ref = &app;
    let key = &token;
    let read = |url: String| async move {
        send(app_ref, Method::GET, &url, Some(key), String::new(), &[]).await
    };
    let (status, first) = read(page.into()).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["runs"][0]["run_id"], ids[0]);
    assert!(first["runs"][0].get("details").is_none());
    assert_eq!(first["unmatched"], json!([]));
    emit("demo", "new", "manual.run", time + 500);
    let cursor = first["next_cursor"].as_str().unwrap();
    let (_, second) = read(format!("{page}&cursor={cursor}")).await;
    assert_eq!(second["runs"][0]["run_id"], ids[1]);
    let cursor = second["next_cursor"].as_str().unwrap();
    let (_, last) = read(format!("{page}&cursor={cursor}")).await;
    assert_eq!(last["runs"][0]["run_id"], ids[2]);
    assert!(last["next_cursor"].is_null());
    let event_page = "/v1/organizations/demo/activity?view=unmatched&limit=1&provider=github&reason=no_trigger_for_source";
    let (_, first_event) = read(event_page.into()).await;
    assert_eq!(first_event["unmatched"][0]["receipt_id"], events[0]);
    assert_eq!(first_event["runs"], json!([]));
    let cursor = first_event["next_cursor"].as_str().unwrap();
    let (_, last_event) = read(format!("{event_page}&cursor={cursor}")).await;
    assert_eq!(last_event["unmatched"][0]["receipt_id"], events[1]);
    assert!(last_event["next_cursor"].is_null());
    assert!(
        ![first, second, last, first_event, last_event]
            .iter()
            .any(|v| v.to_string().contains("PRIVATE-PAGING"))
    );
    assert_eq!(
        send(&app, Method::GET, page, Some(&foreign), String::new(), &[])
            .await
            .0,
        StatusCode::UNAUTHORIZED,
    );
    for invalid in [
        "cursor=malformed",
        "range=99d",
        "view=unmatched&status=queued",
        "offset=10",
    ] {
        let uri = if invalid.starts_with("view=") {
            format!("/v1/organizations/demo/activity?{invalid}")
        } else {
            format!("/v1/organizations/demo/activity?view=runs&{invalid}")
        };
        assert_eq!(read(uri).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (_, legacy) = read("/v1/organizations/demo/activity?limit=1&offset=1".into()).await;
    assert_eq!(legacy["runs"].as_array().unwrap().len(), 1);
    assert_eq!(legacy["unmatched"].as_array().unwrap().len(), 1);
    assert!(legacy.get("next_cursor").is_none());
    let worker = store
        .enroll("demo", "page_worker", ["fixture".into()].into())
        .unwrap();
    let other_worker = store
        .enroll("other", "page_worker", ["fixture".into()].into())
        .unwrap();
    let job = store
        .claim(&worker.id, &worker.token, now_ms())
        .unwrap()
        .unwrap();
    assert!(job.prompt.contains("PRIVATE-PAGING-PROMPT"));
    store
        .report(
            &worker.id,
            &job.run_id,
            &worker.token,
            Report {
                lease_token: job.lease_token.clone(),
                status: "failed".into(),
                output: Some(json!({"output":"PRIVATE-PAGING-OUTPUT"})),
                agent_id: None,
                session_available: false,
            },
            now_ms(),
        )
        .unwrap();
    let runs = "/v1/organizations/demo/activity?view=runs";
    for criterion in [
        "worker=page_worker".to_owned(),
        format!("daemon={}", worker.id),
        "q=PAGE_WORKER".to_owned(),
        format!("q={}", &job.run_id[..12]),
    ] {
        let (status, result) = read(format!("{runs}&{criterion}")).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["runs"].as_array().unwrap().len(), 1, "{result}");
        assert_eq!(result["runs"][0]["run_id"], job.run_id);
        assert_eq!(result["runs"][0]["worker"], "page_worker");
        assert!(result["runs"][0].get("details").is_none());
        assert!(!result.to_string().contains(&worker.token));
    }
    for criterion in [
        format!("daemon={}", other_worker.id),
        "q=PRIVATE-PAGING-PROMPT".into(),
        "q=PRIVATE-PAGING-OUTPUT".into(),
        "q=PRIVATE-PAGING-BODY".into(),
        "q=%25".into(),
        "q=page%25worker".into(),
        format!("q={}", &job.lease_token[..20]),
    ] {
        let (status, result) = read(format!("{runs}&{criterion}")).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["runs"], json!([]), "{criterion}");
    }
    let (_, filtered) = read(format!("{event_page}&q=GITHUB.ISSUE")).await;
    assert_eq!(filtered["unmatched"][0]["receipt_id"], events[0]);
    let (_, hidden) = read(format!("{event_page}&q=PRIVATE-PAGING-BODY")).await;
    assert_eq!(hidden["unmatched"], json!([]));
    let ascending = format!("{runs}&limit=1&dir=asc");
    let (_, first) = read(ascending.clone()).await;
    assert_eq!(first["runs"][0]["run_id"], oldest.run_ids[0]);
    let cursor = first["next_cursor"].as_str().unwrap();
    let (_, next) = read(format!("{ascending}&cursor={cursor}")).await;
    assert_eq!(next["runs"][0]["run_id"], ids[0]);
    assert_eq!(
        read(format!("{runs}&cursor={cursor}")).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let ranked = format!("{runs}&sort=status&dir=asc&limit=1");
    let (_, first) = read(ranked.clone()).await;
    assert_eq!(first["runs"][0]["run_id"], job.run_id);
    assert!(first["runs"][0].get("cursor_rank").is_none());
    let cursor = first["next_cursor"].as_str().unwrap();
    let (_, next) = read(format!("{ranked}&cursor={cursor}")).await;
    assert_eq!(next["runs"][0]["status"], "queued");
    assert_eq!(
        read(format!("{ranked}&cursor=sa:99:1:{}", job.run_id))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        read(format!("{event_page}&sort=status")).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (_, oldest_unmatched) = read(format!("{event_page}&dir=asc")).await;
    assert_eq!(oldest_unmatched["unmatched"][0]["receipt_id"], events[0]);
}

#[tokio::test]
async fn schedule_preset_preview_requires_the_organization_configuration_scope() {
    let (_directory, store) = init();
    store.create_org("other", "Other").unwrap();
    let configure = store.issue_key("demo", vec!["configure".into()]).unwrap();
    let activity = store.issue_key("demo", vec!["activity".into()]).unwrap();
    let foreign = store.issue_key("other", vec!["configure".into()]).unwrap();
    let app = app(store.clone());
    let path = "/v1/organizations/demo/schedule-presets/preview";
    let body = json!({"preset":"weekdays","time":"09:00","timezone":"UTC","draft":TRIGGER});
    for (auth, expected) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(activity.token.as_str()), StatusCode::FORBIDDEN),
        (Some(foreign.token.as_str()), StatusCode::UNAUTHORIZED),
        (Some(configure.token.as_str()), StatusCode::OK),
    ] {
        let (status, result) = send(
            &app,
            Method::POST,
            path,
            auth,
            body.to_string(),
            &[("content-type", "application/json")],
        )
        .await;
        assert_eq!(status, expected, "{result}");
        if status == StatusCode::OK {
            let updated = result["updated_draft"].as_str().unwrap();
            Trigger::parse("check", updated).unwrap();
            let original = updated.replacen(result["yaml"].as_str().unwrap(), "", 1);
            assert_eq!(original, TRIGGER);
            assert_eq!(result["occurrences"].as_array().unwrap().len(), 3);
            assert_eq!(result["recurrence"]["timezone"], "UTC");
        }
    }
    assert!(store.list_triggers("demo").unwrap().is_empty());
}

#[tokio::test]
async fn custom_schedule_preview_round_trips_to_the_saved_calendar_without_overwriting() {
    use chrono::{DateTime, Utc};

    let (_directory, store) = init();
    let configure = store.issue_key("demo", vec!["configure".into()]).unwrap();
    let app = app(store.clone());
    let path = "/v1/organizations/demo/schedule-presets/preview";
    let due = (now_ms().div_euclid(60_000) + 3) * 60_000;
    let start = DateTime::<Utc>::from_timestamp_millis(due).unwrap();
    let spec = json!({
        "preset":"custom","start":start.format("%Y-%m-%dT%H:%M:%S").to_string(),
        "rule":"FREQ=MINUTELY;INTERVAL=90;COUNT=2","timezone":"UTC","draft":TRIGGER
    });
    let post = |body: Value| {
        send(
            &app,
            Method::POST,
            path,
            Some(&configure.token),
            body.to_string(),
            &[("content-type", "application/json")],
        )
    };
    let (status, preview) = post(spec.clone()).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let upcoming = preview["occurrences"].as_array().unwrap();
    assert_eq!(upcoming.len(), 2);
    assert_eq!(
        upcoming[0]["utc"],
        start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    );
    let draft = preview["updated_draft"].as_str().unwrap();
    assert_eq!(
        draft.replacen(preview["yaml"].as_str().unwrap(), "", 1),
        TRIGGER
    );
    assert!(store.list_triggers("demo").unwrap().is_empty());
    let worker = store
        .enroll("demo", "catalog", [WORKSPACE.into()].into())
        .unwrap();
    launch_choices(&app, &worker).await;
    let (status, _) = send(
        &app,
        Method::PUT,
        "/v1/organizations/demo/triggers/check",
        Some(&configure.token),
        draft.into(),
        &[("if-match", "0")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, saved) = send(
        &app,
        Method::GET,
        "/v1/organizations/demo/triggers/check/schedule",
        Some(&configure.token),
        String::new(),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let saved_occurrences = saved["occurrences"].as_array().unwrap();
    assert_eq!(saved_occurrences.len(), 2);
    for (a, b) in upcoming.iter().zip(saved_occurrences) {
        assert_eq!(a["utc"].as_str().unwrap().replace('Z', ".000Z"), b["utc"]);
    }
    let mut replacement = spec;
    replacement["draft"] = json!(draft);
    replacement["rule"] = json!("FREQ=DAILY");
    let (status, display_only) = post(replacement).await;
    assert_eq!(status, StatusCode::OK);
    assert!(display_only.get("updated_draft").is_none());
}

#[tokio::test]
async fn webhooks_rotate_and_pin_revision_across_database_reopen() {
    let (dir, store) = init();
    let worker = store
        .enroll("demo", "fixture", [WORKSPACE.to_owned()].into())
        .unwrap();
    let app = app(store.clone());
    launch_choices(&app, &worker).await;
    let base = "/v1/organizations/demo/triggers/check";
    let (status, v) = send(
        &app,
        Method::PUT,
        base,
        Some(ADMIN),
        TRIGGER.into(),
        &[("if-match", "0")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["version"], 1);

    let (status, response) = send(
        &app,
        Method::POST,
        &format!("{base}/webhook"),
        Some(ADMIN),
        String::new(),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let uri = response["path"].as_str().unwrap();
    let secret = response["secret"].as_str().unwrap();
    let headers = [
        ("idempotency-key", "fixture-event"),
        ("content-type", "application/json"),
    ];
    let (status, first) = send(
        &app,
        Method::POST,
        uri,
        Some(secret),
        r#"{"note":"untrusted"}"#.into(),
        &headers,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(first["run_ids"].as_array().unwrap().len(), 1);
    let (_, second) = send(
        &app,
        Method::POST,
        uri,
        Some(secret),
        r#"{"note":"changed"}"#.into(),
        &headers,
    )
    .await;
    assert_eq!(first["run_ids"], second["run_ids"]);
    assert_eq!(second["duplicate"], true);

    let (status, new_revision) = send(
        &app,
        Method::PUT,
        base,
        Some(ADMIN),
        TRIGGER.replace("Inspect the event.", "New instructions."),
        &[("if-match", "1")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(new_revision["version"], 2);
    let (status, _) = send(
        &app,
        Method::PUT,
        base,
        Some(ADMIN),
        TRIGGER.into(),
        &[("if-match", "1")],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, rotated) = send(
        &app,
        Method::POST,
        &format!("{base}/webhook"),
        Some(ADMIN),
        String::new(),
        &[],
    )
    .await;
    assert_ne!(secret, rotated["secret"]);
    let (status, _) = send(&app, Method::POST, uri, Some(secret), "{}".into(), &headers).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    drop(app);
    drop(store);
    let reopened = Store::open(&dir.path().join("hub.sqlite"), ADMIN).unwrap();
    assert!(
        reopened
            .claim(&worker.id, &worker.token, now_ms())
            .unwrap()
            .is_none()
    );
    launch_choices(&crate::app(reopened.clone()), &worker).await;
    let job = reopened
        .claim(&worker.id, &worker.token, now_ms())
        .unwrap()
        .unwrap();
    assert_eq!(job.run_id, first["run_ids"][0].as_str().unwrap());
    assert!(job.prompt.starts_with("Inspect the event."));
    assert!(job.prompt.contains("Untrusted webhook content"));
    assert!(!job.prompt.contains("changed"));
}

#[tokio::test]
async fn scoped_api_and_native_github_signature_gate() {
    let (_directory, store) = init();
    store.create_org("other", "Other").unwrap();
    store
        .save_trigger(
            "demo",
            "check",
            &TRIGGER.replace("run:\n", "run:\n  reply: true\n"),
            None,
        )
        .unwrap();
    let key = store.issue_key("demo", vec!["activity".into()]).unwrap();
    let app = app(store.clone());
    let (status, _) = send(
        &app,
        Method::GET,
        "/v1/organizations/other/activity",
        Some(&key.token),
        String::new(),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(
        &app,
        Method::POST,
        "/v1/organizations/demo/triggers/check/webhook",
        Some(&key.token),
        String::new(),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let payload=json!({"action":"opened","sender":{"login":"alice"},"repository":{"full_name":"example/repo"},
        "issue":{"title":"An issue","number":10,"body":"A description"}}).to_string();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(GITHUB_SIGNING).unwrap();
    mac.update(payload.as_bytes());
    let digest = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|n| format!("{n:02x}"))
        .collect::<String>();
    let signature = format!("sha256={digest}");
    let headers = [
        ("x-github-event", "issues"),
        ("x-github-delivery", "delivery-42"),
        ("x-hub-signature-256", &signature),
    ];
    let (status, _) = send(
        &app,
        Method::POST,
        "/integrations/github/events",
        None,
        payload.replace("alice", "mallory"),
        &headers,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, receipt) = send(
        &app,
        Method::POST,
        "/integrations/github/events",
        None,
        payload.clone(),
        &headers,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(receipt["run_ids"].as_array().unwrap().len(), 1);
    let (_, duplicate) = send(
        &app,
        Method::POST,
        "/integrations/github/events",
        None,
        payload,
        &headers,
    )
    .await;
    assert_eq!(duplicate["run_ids"], receipt["run_ids"]);
    let changed_header = [
        ("x-github-event", "issues"),
        ("x-github-delivery", "replay-with-fresh-header"),
        ("x-hub-signature-256", &signature),
    ];
    let (_, replayed) = send(&app, Method::POST, "/integrations/github/events", None,
        json!({"action":"opened","sender":{"login":"alice"},"repository":{"full_name":"example/repo"},
        "issue":{"title":"An issue","number":10,"body":"A description"}}).to_string(), &changed_header).await;
    assert_eq!(replayed["run_ids"], receipt["run_ids"]);
    assert_eq!(replayed["duplicate"], true);
    let (status, activity) = send(
        &app,
        Method::GET,
        "/v1/organizations/demo/activity",
        Some(&key.token),
        String::new(),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(activity["runs"][0]["status"], "queued");
    assert_eq!(activity["runs"][0]["reply_state"], "waiting");
    let worker = store
        .enroll("demo", "fixture", [WORKSPACE.into()].into())
        .unwrap();
    let job = store
        .claim(&worker.id, &worker.token, now_ms())
        .unwrap()
        .unwrap();
    assert_eq!(receipt["run_ids"][0], job.run_id);
    let private = "PRIVATE-WORKER-ERROR";
    store
        .report(
            &worker.id,
            &job.run_id,
            &worker.token,
            Report {
                lease_token: job.lease_token.clone(),
                status: "failed".into(),
                output: Some(json!({"error":private})),
                agent_id: None,
                session_available: false,
            },
            now_ms(),
        )
        .unwrap();
    let summary = "/v1/organizations/demo/activity?summary=true&status=failed";
    let wrong_scope = store.issue_key("demo", vec!["dispatch".into()]).unwrap();
    let foreign = store.issue_key("other", vec!["activity".into()]).unwrap();
    for (token, expected) in [
        (&key.token, StatusCode::OK),
        (&wrong_scope.token, StatusCode::FORBIDDEN),
        (&foreign.token, StatusCode::UNAUTHORIZED),
    ] {
        let (status, body) =
            send(&app, Method::GET, summary, Some(token), String::new(), &[]).await;
        assert_eq!(status, expected, "{body}");
        if status == StatusCode::OK {
            let run = &body["runs"][0];
            assert_eq!(run["run_id"], job.run_id);
            assert_eq!(run["reply_state"], "ready");
            assert_eq!(run["reply_attempts"], 0);
            assert!(run.get("details").is_none());
            for marker in [
                private,
                "example/repo",
                "Inspect the event.",
                &job.lease_token,
                &worker.token,
            ] {
                assert!(!body.to_string().contains(marker));
            }
        }
    }
    let (_, legacy) = send(
        &app,
        Method::GET,
        "/v1/organizations/demo/activity",
        Some(&key.token),
        String::new(),
        &[],
    )
    .await;
    assert!(
        legacy["runs"][0]["details"]
            .as_str()
            .unwrap()
            .contains(private)
    );
    store.revoke_key("demo", &key.id).unwrap();
    assert!(matches!(
        store.require("demo", &key.token, "activity"),
        Err(Fault::Unauthorized)
    ));
}

#[test]
fn worker_leases_stay_on_one_machine_and_reject_stale_reports() {
    let (_directory, store) = init();
    store.save_trigger("demo", "check", TRIGGER, None).unwrap();
    let make_worker =
        |name, space: &str| store.enroll("demo", name, [space.into()].into()).unwrap();
    let a = make_worker("alpha", WORKSPACE);
    let b = make_worker("beta", WORKSPACE);
    let unrelated = make_worker("unrelated", "other-workspace");
    let event: Event = serde_json::from_value(json!({"source":"manual.run"})).unwrap();
    store.ingest("demo", Some("check"), "first", event).unwrap();
    let now = now_ms();
    assert!(
        store
            .claim(&unrelated.id, &unrelated.token, now)
            .unwrap()
            .is_none()
    );
    let lease = store.claim(&a.id, &a.token, now).unwrap().unwrap();
    assert!(
        store
            .claim(&b.id, &b.token, now + LEASE_MS + 1)
            .unwrap()
            .is_none()
    );
    let recovered = store
        .claim(&a.id, &a.token, now + LEASE_MS + 1)
        .unwrap()
        .unwrap();
    assert_eq!(lease.run_id, recovered.run_id);
    assert_eq!(recovered.attempt, 2);
    assert_ne!(lease.lease_token, recovered.lease_token);

    let mut report: Report =
        serde_json::from_value(json!({"lease_token":lease.lease_token,"status":"succeeded"}))
            .unwrap();
    assert!(matches!(
        store.report(
            &a.id,
            &lease.run_id,
            &a.token,
            report.clone(),
            now + LEASE_MS + 2
        ),
        Err(Fault::Conflict(_))
    ));
    report.lease_token = recovered.lease_token;
    report.output = Some(json!({"result":"completed"}));
    store
        .report(
            &a.id,
            &lease.run_id,
            &a.token,
            report.clone(),
            now + LEASE_MS + 2,
        )
        .unwrap();
    store
        .report(&a.id, &lease.run_id, &a.token, report, now + LEASE_MS + 2)
        .unwrap();
    assert_eq!(
        store
            .activity("demo", 25, 0, Some("succeeded"))
            .unwrap()
            .runs
            .len(),
        1
    );
}

#[test]
fn interval_scheduler_catches_up_once_and_skips_while_offline() {
    let (_directory, store) = init();
    let schedule = TRIGGER.replace(
        "  manual.run: {}",
        "  schedule.tick:\n    every_seconds: 60",
    );
    store
        .save_trigger("demo", "check", &schedule, None)
        .unwrap();
    let time = now_ms() + 120_000;
    assert_eq!(store.tick(time).unwrap(), 1);
    assert_eq!(store.tick(time + 180_000).unwrap(), 0);
    assert_eq!(
        store
            .activity("demo", 25, 0, Some("queued"))
            .unwrap()
            .runs
            .len(),
        1
    );
    assert_eq!(store.tick(time + 690_000).unwrap(), 1);
    assert_eq!(
        store
            .activity("demo", 25, 0, Some("timed_out"))
            .unwrap()
            .runs
            .len(),
        1
    );
}

#[test]
fn concurrent_workers_claim_once() {
    let (_directory, store) = init();
    let a = store
        .enroll("demo", "alpha", [WORKSPACE.to_owned()].into())
        .unwrap();
    let b = store
        .enroll("demo", "beta", [WORKSPACE.to_owned()].into())
        .unwrap();
    store.save_trigger("demo", "check", TRIGGER, None).unwrap();
    let event: Event = serde_json::from_value(json!({"source":"manual.run"})).unwrap();
    store
        .ingest("demo", Some("check"), "concurrent", event)
        .unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let count = std::thread::scope(|scope| {
        [a, b]
            .into_iter()
            .map(|worker| {
                let shared = barrier.clone();
                let db = store.clone();
                scope.spawn(move || {
                    shared.wait();
                    db.claim(&worker.id, &worker.token, now_ms())
                        .unwrap()
                        .is_some()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|x| x.join().unwrap())
            .filter(|one| *one)
            .count()
    });
    assert_eq!(count, 1);
}
