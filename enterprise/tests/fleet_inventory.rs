use axum::{
    Router,
    extract::Request,
    http::{Method, StatusCode, header},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    enrollment::{EnrollmentProof, enrollment_message},
    fleet::MachineProof,
    gate::{Restriction, Scope},
    http::{Management, Role, ScopedCredential},
    license::{LicenseTerms, LicenseVerifier},
    policy::{Effect, PolicyLease, PolicyVerifier, Rule},
    signed_envelope, signing_message,
    store::Store,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering::SeqCst},
};
use tower::ServiceExt;

const ORG: &str = "inventory-fixture";
const OTHER_ORG: &str = "inventory-other-fixture";
const MISSING_ORG: &str = "inventory-missing-fixture";
const INVENTORY: &str = "/v1/organizations/inventory-fixture/machines";
const AUDIT: &str = "/v1/organizations/inventory-fixture/audit";
const ROLLOUT: &str = "/v1/organizations/inventory-fixture/policy-rollouts";
const PREVIEW: &str = "/v1/organizations/inventory-fixture/policy-rollouts/preview";
const HISTORY: &str = "/v1/organizations/inventory-fixture/machines/alpha/policy/history";
const ROLLBACK: &str = "/v1/organizations/inventory-fixture/machines/alpha/policy/rollback";
const ROLLBACK_PREVIEW: &str =
    "/v1/organizations/inventory-fixture/machines/alpha/policy/rollback/preview";
const GROUP: &str = "/v1/organizations/inventory-fixture/machine-groups/canary";
const GROUP_ROLLOUT: &str =
    "/v1/organizations/inventory-fixture/machine-groups/canary/policy-rollouts";
const GROUP_PREVIEW: &str =
    "/v1/organizations/inventory-fixture/machine-groups/canary/policy-rollouts/preview";
const ADMIN: &str = "synthetic-inventory-administrator-token";
const READER: &str = "synthetic-inventory-reader-access-token";
const OTHER: &str = "synthetic-inventory-foreign-reader-token";
const ADMIN_OTHER: &str = "synthetic-inventory-foreign-admin-token";
const MISSING: &str = "synthetic-inventory-unlicensed-reader-token";
const PROVISIONER: &str = "synthetic-inventory-provisioner-token";
const START: i64 = 2_000_000_000;
const LICENSE_END: i64 = START + 120;
const LEASE_END: i64 = START + 70;

struct Fixture {
    dir: tempfile::TempDir,
    now: Arc<AtomicI64>,
    license_key: SigningKey,
    policy_key: SigningKey,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            now: Arc::new(AtomicI64::new(START)),
            license_key: SigningKey::from_bytes(&[31; 32]),
            policy_key: SigningKey::from_bytes(&[32; 32]),
        }
    }

    fn router(&self) -> Router {
        let trust = |key: &SigningKey| [("fixture".into(), key.verifying_key().to_bytes())].into();
        let store = Store::open(
            self.dir.path().join("inventory.sqlite"),
            LicenseVerifier::new(trust(&self.license_key)).unwrap(),
            PolicyVerifier::new(trust(&self.policy_key), None).unwrap(),
        )
        .unwrap();
        let credentials = [
            (ORG, Role::Administrator, ADMIN),
            (ORG, Role::Reader, READER),
            (ORG, Role::Provisioner, PROVISIONER),
            (OTHER_ORG, Role::Reader, OTHER),
            (OTHER_ORG, Role::Administrator, ADMIN_OTHER),
            (MISSING_ORG, Role::Reader, MISSING),
        ]
        .into_iter()
        .map(|(org, role, token)| {
            ScopedCredential::new(
                org.into(),
                role,
                &base16ct::lower::encode_string(&Sha256::digest(token)),
            )
            .unwrap()
        })
        .collect();
        let clock = self.now.clone();
        Management::with_clock(Arc::new(store), credentials, move || clock.load(SeqCst))
            .unwrap()
            .router()
    }

    fn at(&self, offset: i64) -> i64 {
        let now = START + offset;
        self.now.store(now, SeqCst);
        now
    }

    async fn install_license(&self, app: &Router, license: &LicenseTerms, admin: &str) {
        let path = format!("/v1/organizations/{}/license", license.organization_id);
        send(
            app,
            Method::PUT,
            &path,
            Some(admin),
            json!({"signed": envelope(Domain::License, &self.license_key, license)}),
            StatusCode::OK,
        )
        .await;
    }

    async fn install_policy(&self, app: &Router, lease: &PolicyLease) {
        send(
            app,
            Method::PUT,
            &format!("{INVENTORY}/{}/policy", lease.machine_id),
            Some(ADMIN),
            json!({"signed": envelope(Domain::PolicyLease, &self.policy_key, lease)}),
            StatusCode::OK,
        )
        .await;
    }
}

fn envelope(domain: Domain, key: &SigningKey, terms: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(terms).unwrap();
    let sig = key.sign(&signing_message(domain, "fixture", &bytes).unwrap());
    signed_envelope("fixture", &bytes, &sig.to_bytes()).unwrap()
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Value,
    expected: StatusCode,
) -> Value {
    let mut req = Request::builder().method(method.clone()).uri(path);
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = if body.is_null() {
        axum::body::Body::empty()
    } else {
        req = req.header(header::CONTENT_TYPE, "application/json");
        axum::body::Body::from(body.to_string())
    };
    let response = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
    assert_eq!(
        parts.status,
        expected,
        "{method} {path}: {}",
        String::from_utf8_lossy(&body)
    );
    if expected == StatusCode::OK
        && (method == Method::GET && path != AUDIT
            || matches!(
                path,
                PREVIEW
                    | ROLLOUT
                    | GROUP
                    | GROUP_PREVIEW
                    | GROUP_ROLLOUT
                    | ROLLBACK
                    | ROLLBACK_PREVIEW
            ))
    {
        assert_eq!(parts.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(parts.headers[header::CONTENT_TYPE], "application/json");
    }
    serde_json::from_slice(&body).unwrap_or_else(|_| {
        assert!(
            matches!(
                expected,
                StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE
            ),
            "{method} {path} returned no JSON"
        );
        Value::Null
    })
}

async fn seed_policy_history(
    fixture: &Fixture,
    app: &Router,
    now: i64,
) -> (PolicyLease, PolicyLease) {
    let mut license = license(ORG, 1, ["alpha".to_owned()]);
    license.not_before = now - 1;
    license.expires_at = now + 600;
    fixture.install_license(app, &license, ADMIN).await;
    enroll(app, "alpha", &SigningKey::from_bytes(&[79; 32])).await;
    let first = PolicyLease {
        schema: 1,
        organization_id: ORG.into(),
        machine_id: "alpha".into(),
        license_id: license.license_id,
        license_revision: 1,
        revision: 1,
        issued_at: now - 1,
        expires_at: now + 300,
        rules: vec![Rule {
            subject: "fixture-private-subject".into(),
            action: "workspace_create".into(),
            resource: "repo/private/workspace".into(),
            effect: Effect::Allow,
        }],
        restrictions: vec![Restriction {
            scope: Scope::Organization,
            rule: Rule {
                subject: "*".into(),
                action: "workspace_delete".into(),
                resource: "*".into(),
                effect: Effect::Deny,
            },
            live_approval: false,
        }],
    };
    let mut second = first.clone();
    second.revision = 2;
    second.rules[0].effect = Effect::Deny;
    second.restrictions.clear();
    fixture.install_policy(app, &first).await;
    fixture.install_policy(app, &second).await;
    (first, second)
}

fn rollback_input(
    fixture: &Fixture,
    expected_revision: u64,
    source_revision: u64,
    policy: &PolicyLease,
) -> Value {
    json!({"expected_revision":expected_revision,"source_revision":source_revision,
        "signed":envelope(Domain::PolicyLease, &fixture.policy_key, policy)})
}

fn rollback_report(preview: bool, changed: bool) -> Value {
    json!({"organization_id":ORG,"machine_id":"alpha","source_revision":1,"revision":3,
        "preview":preview,"changed":changed})
}

#[tokio::test]
async fn policy_history_and_signed_rollback_are_private_atomic_and_restart_safe() {
    let fixture = Fixture::new();
    let app = fixture.router();
    let (mut first, second) = seed_policy_history(&fixture, &app, START).await;
    let history = |query: &str| format!("{HISTORY}{query}");
    let read = async |app: &Router, query: &str| {
        send(
            app,
            Method::GET,
            &history(query),
            Some(READER),
            Value::Null,
            StatusCode::OK,
        )
        .await
    };
    let rollback = async |app: &Router, path: &str, body, expected| {
        send(app, Method::POST, path, Some(ADMIN), body, expected).await
    };
    let revision = |lease: &PolicyLease, installed_at, restored_from: Option<u64>| {
        json!({"revision":lease.revision,"license_revision":lease.license_revision,"issued_at":lease.issued_at,
            "expires_at":lease.expires_at,"installed_at":installed_at,"rule_count":lease.rules.len(),
            "restriction_count":lease.restrictions.len(),"restored_from":restored_from})
    };
    let before = read(&app, "").await;
    assert_eq!(
        before,
        json!({"organization_id":ORG,"machine_id":"alpha","current_revision":2,
        "revisions":[revision(&second, START, None), revision(&first, START, None)],"next_before":null})
    );
    assert_eq!(read(&app, "?limit=1").await["next_before"], 2);
    assert_eq!(
        read(&app, "?limit=1&before=2").await["revisions"],
        json!([revision(&first, START, None)])
    );
    assert_eq!(read(&app, "?before=1").await["revisions"], json!([]));
    for query in [
        "?limit=0",
        "?limit=101",
        "?before=oops",
        "?limit=1&limit=2",
        "?unexpected=1",
    ] {
        send(
            &app,
            Method::GET,
            &history(query),
            Some(READER),
            Value::Null,
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    for token in [PROVISIONER, ADMIN_OTHER] {
        send(
            &app,
            Method::GET,
            HISTORY,
            Some(token),
            Value::Null,
            StatusCode::FORBIDDEN,
        )
        .await;
    }

    first.revision = 3;
    first.issued_at = fixture.at(1);
    let proposed = rollback_input(&fixture, 2, 1, &first);
    let mut mismatched = first.clone();
    mismatched.restrictions.clear();
    let mut wrong_rule = first.clone();
    wrong_rule.rules[0].effect = Effect::Deny;
    let audit_before = audit(&app).await;
    let inventory_before = inventory(&app, "").await;
    for path in [ROLLBACK_PREVIEW, ROLLBACK] {
        for (token, error) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some(READER), StatusCode::FORBIDDEN),
            (Some(ADMIN_OTHER), StatusCode::FORBIDDEN),
        ] {
            send(&app, Method::POST, path, token, proposed.clone(), error).await;
        }
        for (input, error) in [
            (rollback_input(&fixture, 1, 1, &first), StatusCode::CONFLICT),
            (
                rollback_input(&fixture, 2, 99, &first),
                StatusCode::CONFLICT,
            ),
            (
                rollback_input(&fixture, 2, 1, &mismatched),
                StatusCode::CONFLICT,
            ),
            (
                rollback_input(&fixture, 2, 1, &wrong_rule),
                StatusCode::CONFLICT,
            ),
            (
                json!({"expected_revision":2,"source_revision":1,"signed":proposed["signed"],"extra":true}),
                StatusCode::BAD_REQUEST,
            ),
            (
                json!({"expected_revision":2,"source_revision":1,"signed":"x".repeat(2 * 1024 * 1024)}),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            rollback(&app, path, input, error).await;
        }
    }
    assert_eq!(
        rollback(&app, ROLLBACK_PREVIEW, proposed.clone(), StatusCode::OK).await,
        rollback_report(true, true)
    );
    assert_eq!(read(&app, "").await, before);
    assert_eq!(inventory(&app, "").await, inventory_before);
    assert_eq!(audit(&app).await, audit_before);
    assert_eq!(
        rollback(&app, ROLLBACK, proposed.clone(), StatusCode::OK).await,
        rollback_report(false, true)
    );
    let published = audit(&app).await;
    assert!(published.len() > audit_before.len());
    drop(app);

    let app = fixture.router();
    assert_eq!(
        read(&app, "?limit=1").await,
        json!({"organization_id":ORG,"machine_id":"alpha",
        "current_revision":3,"revisions":[revision(&first, START + 1, Some(1))],"next_before":3})
    );
    assert_eq!(
        inventory(&app, "").await["machines"][0]["policy_revision"],
        3
    );
    assert_eq!(
        rollback(&app, ROLLBACK, proposed.clone(), StatusCode::OK).await,
        rollback_report(false, false)
    );
    assert_eq!(audit(&app).await, published);
    first.revision = 4;
    first.expires_at = START + 10;
    fixture.at(10);
    rollback(
        &app,
        ROLLBACK,
        rollback_input(&fixture, 3, 1, &first),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(read(&app, "").await["current_revision"], 3);
}

#[cfg(feature = "sso")]
#[tokio::test]
async fn policy_history_and_rollback_cli_require_explicit_apply() {
    use std::process::Command;

    let fixture = Fixture::new();
    let now = pilsner_enterprise::http::utc_seconds();
    fixture.now.store(now, SeqCst);
    let app = fixture.router();
    let (mut first, _) = seed_policy_history(&fixture, &app, now).await;
    first.revision = 3;
    first.issued_at = now;
    let trust = fixture.dir.path().join("trust.json");
    let input = fixture.dir.path().join("rollback.json");
    let db = fixture.dir.path().join("inventory.sqlite");
    let public = |key: &SigningKey| {
        key.verifying_key()
            .to_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    std::fs::write(&trust, json!({"license_keys":{"fixture":public(&fixture.license_key)},"policy_keys":{"fixture":public(&fixture.policy_key)}}).to_string()).unwrap();
    std::fs::write(&input, rollback_input(&fixture, 2, 1, &first).to_string()).unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_pilsner-enterprise"))
            .arg("--db")
            .arg(&db)
            .arg("--trust-file")
            .arg(&trust)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let history = ["policy-history", ORG, "alpha", "--limit", "1"];
    let mut rollback = vec!["rollback-policy", ORG, "alpha", input.to_str().unwrap()];
    let before = run(&history);
    assert_eq!(before["current_revision"], 2);
    assert_eq!(
        run(&[
            "policy-history",
            ORG,
            "alpha",
            "--before",
            "2",
            "--limit",
            "1"
        ])["revisions"][0]["revision"],
        1
    );
    assert_eq!(run(&rollback), rollback_report(true, true));
    assert_eq!(run(&history), before);
    rollback.push("--apply");
    assert_eq!(run(&rollback), rollback_report(false, true));
    assert_eq!(run(&history)["revisions"][0]["restored_from"], 1);
    let published = audit(&app).await;
    assert_eq!(run(&rollback), rollback_report(false, false));
    assert_eq!(audit(&app).await, published);
}

async fn audit(app: &Router) -> Vec<Value> {
    serde_json::from_value(
        send(
            app,
            Method::GET,
            AUDIT,
            Some(READER),
            Value::Null,
            StatusCode::OK,
        )
        .await,
    )
    .unwrap()
}

async fn group_get(app: &Router, token: &str, status: StatusCode) -> Value {
    send(app, Method::GET, GROUP, Some(token), Value::Null, status).await
}

async fn group_put(app: &Router, body: Value, status: StatusCode) -> Value {
    send(app, Method::PUT, GROUP, Some(ADMIN), body, status).await
}

async fn group_rollout(app: &Router, path: &str, body: Value, status: StatusCode) -> Value {
    send(app, Method::POST, path, Some(ADMIN), body, status).await
}

#[cfg(feature = "sso")]
#[tokio::test]
async fn machine_group_cli_previews_then_publishes_only_the_current_group() {
    use std::process::Command;

    let fixture = Fixture::new();
    // The CLI evaluates the real UTC clock in its own process.
    let now = pilsner_enterprise::http::utc_seconds();
    fixture.now.store(now, SeqCst);
    let app = fixture.router();
    let mut license = license(ORG, 1, ["alpha".to_owned()]);
    license.not_before = now - 1;
    license.expires_at = now + 600;
    fixture.install_license(&app, &license, ADMIN).await;
    enroll(&app, "alpha", &SigningKey::from_bytes(&[78; 32])).await;

    let trust = fixture.dir.path().join("trust.json");
    let update = fixture.dir.path().join("group.json");
    let batch = fixture.dir.path().join("batch.json");
    let write = |path, value: Value| std::fs::write(path, value.to_string()).unwrap();
    let public = |key: &SigningKey| {
        key.verifying_key()
            .to_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    write(
        &trust,
        json!({"license_keys":{"fixture":public(&fixture.license_key)},
        "policy_keys":{"fixture":public(&fixture.policy_key)}}),
    );
    write(
        &update,
        json!({"expected_revision":0,"license_revision":1,"machine_ids":["alpha"]}),
    );
    let lease = PolicyLease {
        schema: 1,
        organization_id: ORG.into(),
        machine_id: "alpha".into(),
        license_id: license.license_id.clone(),
        license_revision: 1,
        revision: 1,
        issued_at: now - 1,
        expires_at: now + 300,
        rules: vec![],
        restrictions: vec![],
    };
    let policy = json!({"machine_id":"alpha","signed":envelope(Domain::PolicyLease, &fixture.policy_key, &lease)});
    write(
        &batch,
        json!({"group_revision":1,"license_revision":1,"policies":[policy]}),
    );

    let database = fixture.dir.path().join("inventory.sqlite");
    let run = |args: &[&str], expected: bool| {
        let result = Command::new(env!("CARGO_BIN_EXE_pilsner-enterprise"))
            .arg("--db")
            .arg(&database)
            .arg("--trust-file")
            .arg(&trust)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            result.status.success(),
            expected,
            "{}: {}",
            args[0],
            String::from_utf8_lossy(&result.stderr)
        );
        if expected {
            serde_json::from_slice(&result.stdout).unwrap()
        } else {
            Value::Null
        }
    };
    let get = ["machine-group", ORG, "canary"];
    let set = ["set-machine-group", ORG, "canary", update.to_str().unwrap()];
    let rollout = |apply| {
        let mut args = vec![
            "rollout-policies",
            ORG,
            batch.to_str().unwrap(),
            "--group",
            "canary",
        ];
        if apply {
            args.push("--apply");
        }
        run(&args, true)
    };
    run(&get, false);
    let group = run(&set, true);
    assert_eq!(
        group,
        json!({"organization_id":ORG,"group_id":"canary","revision":1,
        "license_revision":1,"machine_ids":["alpha"],"current":true})
    );
    assert_eq!(run(&get, true), group);

    let before = inventory(&app, "").await;
    let before_audit = audit(&app).await;
    let report = |preview, changed| {
        json!({"organization_id":ORG,"license_revision":1,"preview":preview,
        "machines":[{"machine_id":"alpha","revision":1,"changed":changed}]})
    };
    run(
        &["rollout-policies", ORG, batch.to_str().unwrap(), "--apply"],
        false,
    );
    write(&batch, json!({"license_revision":1,"policies":[policy]}));
    run(
        &[
            "rollout-policies",
            ORG,
            batch.to_str().unwrap(),
            "--group",
            "canary",
            "--apply",
        ],
        false,
    );
    write(
        &batch,
        json!({"group_revision":1,"license_revision":1,"policies":[policy]}),
    );
    assert_eq!(rollout(false), report(true, true));
    assert_eq!(inventory(&app, "").await, before);
    assert_eq!(audit(&app).await, before_audit);
    assert_eq!(rollout(true), report(false, true));
    drop(app);
    let app = fixture.router();
    assert_eq!(
        inventory(&app, "").await["machines"][0],
        row("alpha", "pending", Some(now), Some((1, now + 300)), None)
    );
    assert_eq!(run(&get, true), group);
    let published = audit(&app).await;
    assert_eq!(rollout(true), report(false, false));
    assert_eq!(audit(&app).await, published);

    write(
        &update,
        json!({"expected_revision":1,"license_revision":1,"machine_ids":[]}),
    );
    assert_eq!(run(&set, true)["revision"], 2);
    run(
        &[
            "rollout-policies",
            ORG,
            batch.to_str().unwrap(),
            "--group",
            "canary",
            "--apply",
        ],
        false,
    );
    assert_eq!(
        inventory(&app, "").await["machines"][0]["policy_revision"],
        1
    );
}

#[tokio::test]
async fn machine_groups_use_scoped_roles_and_license_bound_revisions() {
    let fixture = Fixture::new();
    let app = fixture.router();
    let mut license = license(ORG, 3, ["alpha", "bravo", "spare"].map(str::to_owned));
    fixture.install_license(&app, &license, ADMIN).await;
    for (id, seed) in [("alpha", 71), ("bravo", 72)] {
        enroll(&app, id, &SigningKey::from_bytes(&[seed; 32])).await;
    }

    let request = |expected_revision, license_revision, machine_ids: &[&str]| json!({"expected_revision": expected_revision, "license_revision": license_revision, "machine_ids": machine_ids});
    let group = |revision, license_revision, machine_ids: &[&str], current| {
        json!({"organization_id": ORG, "group_id": "canary", "revision": revision,
            "license_revision": license_revision, "machine_ids": machine_ids, "current": current})
    };

    assert_eq!(
        group_get(&app, READER, StatusCode::NOT_FOUND).await,
        json!({"error":"machine_group_not_found"})
    );
    for token in [PROVISIONER, ADMIN_OTHER] {
        group_get(&app, token, StatusCode::FORBIDDEN).await;
    }
    for (method, path) in [
        (Method::PUT, GROUP),
        (Method::POST, GROUP_PREVIEW),
        (Method::POST, GROUP_ROLLOUT),
    ] {
        for (token, expected) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some(READER), StatusCode::FORBIDDEN),
            (Some(PROVISIONER), StatusCode::FORBIDDEN),
            (Some(ADMIN_OTHER), StatusCode::FORBIDDEN),
            (Some(ADMIN), StatusCode::BAD_REQUEST),
        ] {
            let mut request = Request::builder()
                .method(method.clone())
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json");
            if let Some(token) = token {
                request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            let reply = app
                .clone()
                .oneshot(request.body(axum::body::Body::from("{")).unwrap())
                .await
                .unwrap();
            assert_eq!(reply.status(), expected, "{method} {path}");
        }
    }
    for (body, status) in [
        (request(0, 1, &["alpha", "alpha"]), StatusCode::BAD_REQUEST),
        (request(0, 1, &["bad/id"]), StatusCode::BAD_REQUEST),
        (request(0, 1, &["spare"]), StatusCode::UNPROCESSABLE_ENTITY),
        (request(0, 2, &["alpha"]), StatusCode::CONFLICT),
        (request(1, 1, &["alpha"]), StatusCode::CONFLICT),
        (
            json!({"expected_revision":0,"license_revision":1,"machine_ids":(0..101).map(|n| format!("host{n}")).collect::<Vec<_>>()}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"expected_revision":0,"license_revision":1,"machine_ids":["x".repeat(64 * 1024)]}),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        group_put(&app, body, status).await;
    }

    let create = request(0, 1, &["bravo", "alpha"]);
    let enrolled = group(1, 1, &["alpha", "bravo"], true);
    assert_eq!(
        group_put(&app, create.clone(), StatusCode::OK).await,
        enrolled
    );
    assert_eq!(group_get(&app, ADMIN, StatusCode::OK).await, enrolled);
    let before = audit(&app).await;
    drop(app);
    let app = fixture.router();
    assert_eq!(group_get(&app, READER, StatusCode::OK).await, enrolled);
    assert_eq!(group_put(&app, create, StatusCode::OK).await, enrolled);
    group_put(&app, request(0, 1, &["alpha"]), StatusCode::CONFLICT).await;
    assert_eq!(audit(&app).await, before);

    license.revision = 2;
    fixture.install_license(&app, &license, ADMIN).await;
    assert_eq!(
        group_get(&app, READER, StatusCode::OK).await,
        group(1, 1, &["alpha", "bravo"], false)
    );
    group_put(&app, request(1, 1, &[]), StatusCode::CONFLICT).await;
    assert_eq!(
        group_put(&app, request(1, 2, &[]), StatusCode::OK).await,
        group(2, 2, &[], true)
    );
    fixture.at(LICENSE_END - START);
    assert_eq!(
        group_get(&app, READER, StatusCode::UNPROCESSABLE_ENTITY).await,
        json!({"error":"enterprise_or_lease_inactive"})
    );
    group_put(&app, request(2, 2, &[]), StatusCode::UNPROCESSABLE_ENTITY).await;
}

#[tokio::test]
async fn machine_group_rollouts_require_exact_current_membership() {
    let fixture = Fixture::new();
    let app = fixture.router();
    let license = license(ORG, 3, ["alpha", "bravo", "other"].map(str::to_owned));
    fixture.install_license(&app, &license, ADMIN).await;
    for (id, seed) in [("alpha", 73), ("bravo", 74), ("other", 75)] {
        enroll(&app, id, &SigningKey::from_bytes(&[seed; 32])).await;
    }
    group_put(
        &app,
        json!({"expected_revision":0,"license_revision":1,"machine_ids":["alpha","bravo"]}),
        StatusCode::OK,
    )
    .await;
    let policy = |id: &str, signer: &SigningKey| {
        let lease = PolicyLease {
            schema: 1,
            organization_id: ORG.into(),
            machine_id: id.into(),
            license_id: license.license_id.clone(),
            license_revision: 1,
            revision: 1,
            issued_at: START,
            expires_at: LEASE_END,
            rules: vec![],
            restrictions: vec![],
        };
        json!({"machine_id":id,"signed":envelope(Domain::PolicyLease, signer, &lease)})
    };
    let alpha = policy("alpha", &fixture.policy_key);
    let bravo = policy("bravo", &fixture.policy_key);
    let other = policy("other", &fixture.policy_key);
    let batch = |group_revision, policies: Vec<Value>| json!({"group_revision":group_revision,"license_revision":1,"policies":policies});
    let proposed = batch(1, vec![bravo.clone(), alpha.clone()]);
    let prior = inventory(&app, "").await;
    let audit_before = audit(&app).await;

    for path in [GROUP_PREVIEW, GROUP_ROLLOUT] {
        for (body, status) in [
            (
                batch(2, vec![alpha.clone(), bravo.clone()]),
                StatusCode::CONFLICT,
            ),
            (batch(1, vec![alpha.clone()]), StatusCode::CONFLICT),
            (
                batch(1, vec![alpha.clone(), other.clone()]),
                StatusCode::CONFLICT,
            ),
            (
                batch(
                    1,
                    vec![alpha.clone(), policy("bravo", &fixture.license_key)],
                ),
                StatusCode::BAD_REQUEST,
            ),
            (
                batch(
                    1,
                    vec![
                        alpha.clone(),
                        json!({"machine_id":"bravo","signed":"x".repeat(2 * 1024 * 1024)}),
                    ],
                ),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            group_rollout(&app, path, body, status).await;
            assert_eq!(inventory(&app, "").await, prior);
            assert_eq!(audit(&app).await, audit_before);
        }
    }
    let report = |preview, changed| {
        json!({"organization_id":ORG,"license_revision":1,"preview":preview,
        "machines":[{"machine_id":"alpha","revision":1,"changed":changed},{"machine_id":"bravo","revision":1,"changed":changed}]})
    };
    assert_eq!(
        group_rollout(&app, GROUP_PREVIEW, proposed.clone(), StatusCode::OK).await,
        report(true, true)
    );
    assert_eq!(inventory(&app, "").await, prior);
    assert_eq!(audit(&app).await, audit_before);
    assert_eq!(
        group_rollout(&app, GROUP_ROLLOUT, proposed.clone(), StatusCode::OK).await,
        report(false, true)
    );
    let updated = inventory(&app, "").await;
    assert_eq!(
        updated["machines"],
        json!([
            row("alpha", "pending", Some(START), Some((1, LEASE_END)), None),
            row("bravo", "pending", Some(START), Some((1, LEASE_END)), None),
            prior["machines"][2],
        ])
    );
    let published = audit(&app).await;
    assert_eq!(
        published[audit_before.len()..]
            .iter()
            .filter(|event| event["kind"] == "policy_installed")
            .count(),
        2
    );
    assert_eq!(
        group_rollout(&app, GROUP_ROLLOUT, proposed.clone(), StatusCode::OK).await,
        report(false, false)
    );
    assert_eq!(audit(&app).await, published);

    group_put(
        &app,
        json!({"expected_revision":1,"license_revision":1,"machine_ids":[]}),
        StatusCode::OK,
    )
    .await;
    group_rollout(&app, GROUP_ROLLOUT, proposed.clone(), StatusCode::CONFLICT).await;
    group_rollout(
        &app,
        GROUP_PREVIEW,
        batch(2, vec![alpha, bravo]),
        StatusCode::CONFLICT,
    )
    .await;
    fixture.at(LICENSE_END - START);
    group_rollout(
        &app,
        GROUP_ROLLOUT,
        proposed,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
}

#[tokio::test]
async fn policy_rollout_preview_and_publish_are_atomic_and_idempotent() {
    const FIRST: &str = "alpha";
    const SECOND: &str = "bravo";
    const SPARE: &str = "spare";
    let fixture = Fixture::new();
    let app = fixture.router();
    let license = license(ORG, 3, [FIRST, SECOND, SPARE].map(str::to_owned));
    fixture.install_license(&app, &license, ADMIN).await;
    let first_key = SigningKey::from_bytes(&[53; 32]);
    let second_key = SigningKey::from_bytes(&[54; 32]);
    enroll(&app, FIRST, &first_key).await;
    enroll(&app, SECOND, &second_key).await;

    let lease = |org: &str, machine: &str, revision| PolicyLease {
        schema: 1,
        organization_id: org.into(),
        machine_id: machine.into(),
        license_id: license.license_id.clone(),
        license_revision: 1,
        revision,
        issued_at: START,
        expires_at: LEASE_END,
        rules: vec![],
        restrictions: vec![],
    };
    fixture.install_policy(&app, &lease(ORG, SECOND, 2)).await;
    let seen = fixture.at(1);
    let proof = MachineProof::sign(ORG, SECOND, &second_key, seen).unwrap();
    fetch(&app, SECOND, &proof, StatusCode::OK).await;
    let prior = inventory(&app, "").await;
    assert_eq!(
        prior["machines"][1],
        row(
            SECOND,
            "served",
            Some(START),
            Some((2, LEASE_END)),
            Some((seen, 1, Some(2)))
        )
    );
    let audit_before = audit(&app).await;

    let item = |machine: &str, lease: PolicyLease, key: &SigningKey| json!({"machine_id": machine, "signed": envelope(Domain::PolicyLease, key, &lease)});
    let valid_item =
        |machine, revision| item(machine, lease(ORG, machine, revision), &fixture.policy_key);
    let first = valid_item(FIRST, 1);
    let second = valid_item(SECOND, 3);
    let batch = |policies: Vec<Value>| json!({"license_revision": 1, "policies": policies});
    let proposed = batch(vec![second.clone(), first.clone()]);

    for path in [PREVIEW, ROLLOUT] {
        for token in [READER, PROVISIONER, ADMIN_OTHER] {
            send(
                &app,
                Method::POST,
                path,
                Some(token),
                proposed.clone(),
                StatusCode::FORBIDDEN,
            )
            .await;
        }
        for (payload, code) in [
            (
                batch(vec![first.clone(), first.clone()]),
                StatusCode::BAD_REQUEST,
            ),
            (
                batch(vec![
                    first.clone(),
                    item(SECOND, lease(ORG, SECOND, 3), &fixture.license_key),
                ]),
                StatusCode::BAD_REQUEST,
            ),
            (
                batch(vec![
                    first.clone(),
                    item(SECOND, lease(OTHER_ORG, SECOND, 3), &fixture.policy_key),
                ]),
                StatusCode::FORBIDDEN,
            ),
            (
                batch(vec![first.clone(), valid_item(SECOND, 1)]),
                StatusCode::CONFLICT,
            ),
            (
                batch(vec![first.clone(), valid_item(SPARE, 1)]),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                json!({"license_revision": 2, "policies": [first.clone(), second.clone()]}),
                StatusCode::CONFLICT,
            ),
        ] {
            send(&app, Method::POST, path, Some(ADMIN), payload, code).await;
            assert_eq!(inventory(&app, "").await, prior);
            assert_eq!(audit(&app).await, audit_before);
        }
    }
    for (payload, code) in [
        (batch(vec![]), StatusCode::BAD_REQUEST),
        (batch((0..101).map(|n| json!({"machine_id": format!("machine-{n}"), "signed": first["signed"]})).collect()), StatusCode::BAD_REQUEST),
        (batch(vec![json!({"machine_id": FIRST, "signed": "x".repeat(1024 * 1024)})]), StatusCode::BAD_REQUEST),
        (batch(vec![json!({"machine_id": FIRST, "signed": "x".repeat(2 * 1024 * 1024)})]), StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        send(&app, Method::POST, ROLLOUT, Some(ADMIN), payload, code).await;
    }

    let result = |preview, changed| {
        json!({
            "organization_id": ORG,
            "license_revision": 1,
            "preview": preview,
            "machines": [
                {"machine_id": FIRST, "revision": 1, "changed": changed},
                {"machine_id": SECOND, "revision": 3, "changed": changed},
            ],
        })
    };
    assert_eq!(
        send(
            &app,
            Method::POST,
            PREVIEW,
            Some(ADMIN),
            proposed.clone(),
            StatusCode::OK
        )
        .await,
        result(true, true)
    );
    assert_eq!(inventory(&app, "").await, prior);
    assert_eq!(audit(&app).await, audit_before);
    assert_eq!(
        send(
            &app,
            Method::POST,
            ROLLOUT,
            Some(ADMIN),
            proposed.clone(),
            StatusCode::OK
        )
        .await,
        result(false, true)
    );

    let pending = page(
        &license,
        2,
        vec![
            row(FIRST, "pending", Some(START), Some((1, LEASE_END)), None),
            row(
                SECOND,
                "pending",
                Some(START),
                Some((3, LEASE_END)),
                Some((seen, 1, Some(2))),
            ),
            row(SPARE, "unenrolled", None, None, None),
        ],
        None,
    );
    assert_eq!(inventory(&app, "").await, pending);
    let published = audit(&app).await;
    let mut installations: Vec<_> = published[audit_before.len()..]
        .iter()
        .filter(|event| event["kind"] == "policy_installed")
        .map(|event| {
            (
                event["machine_id"].as_str().unwrap(),
                event["revision"].as_u64().unwrap(),
            )
        })
        .collect();
    installations.sort_unstable();
    assert_eq!(installations, [(FIRST, 1), (SECOND, 3)]);

    assert_eq!(
        send(
            &app,
            Method::POST,
            ROLLOUT,
            Some(ADMIN),
            proposed.clone(),
            StatusCode::OK
        )
        .await,
        result(false, false)
    );
    assert_eq!(
        send(
            &app,
            Method::POST,
            PREVIEW,
            Some(ADMIN),
            proposed,
            StatusCode::OK
        )
        .await,
        result(true, false)
    );
    assert_eq!(audit(&app).await, published);
    assert_eq!(inventory(&app, "").await, pending);

    let now = fixture.at(2);
    for (machine, key, revision) in [(FIRST, &first_key, 1), (SECOND, &second_key, 3)] {
        let proof = MachineProof::sign(ORG, machine, key, now).unwrap();
        fetch(&app, machine, &proof, StatusCode::OK).await;
        let actual = inventory(&app, "").await;
        assert!(actual["machines"].as_array().unwrap().contains(&row(
            machine,
            "served",
            Some(START),
            Some((revision, LEASE_END)),
            Some((now, 1, Some(revision)))
        )));
    }
}

async fn enroll(app: &Router, id: &str, key: &SigningKey) {
    let path = format!("{INVENTORY}/{id}/enrollment");
    let challenge = send(
        app,
        Method::POST,
        &path,
        Some(ADMIN),
        json!({"seconds":30}),
        StatusCode::OK,
    )
    .await;
    let token = challenge["token"].as_str().unwrap().to_owned();
    let public = key.verifying_key().to_bytes();
    let proof = EnrollmentProof {
        signature: URL_SAFE_NO_PAD.encode(
            key.sign(&enrollment_message(ORG, id, &token, &public).unwrap())
                .to_bytes(),
        ),
        public_key: public.iter().map(|byte| format!("{byte:02x}")).collect(),
        token,
    };
    let enrolled = send(app, Method::PUT, &path, None, json!(proof), StatusCode::OK).await;
    assert_eq!(enrolled["machine_id"], id);
}

async fn inventory(app: &Router, query: &str) -> Value {
    send(
        app,
        Method::GET,
        &format!("{INVENTORY}{query}"),
        Some(READER),
        Value::Null,
        StatusCode::OK,
    )
    .await
}

async fn fetch(app: &Router, machine: &str, proof: &MachineProof, expected: StatusCode) -> Value {
    send(
        app,
        Method::POST,
        &format!("{INVENTORY}/{machine}/policy/fetch"),
        None,
        json!(proof),
        expected,
    )
    .await
}

fn license(org: &str, max_machines: u32, ids: impl IntoIterator<Item = String>) -> LicenseTerms {
    LicenseTerms {
        schema: 1,
        license_id: "inventory-license".into(),
        organization_id: org.into(),
        revision: 1,
        not_before: START,
        expires_at: LICENSE_END,
        max_machines,
        machine_ids: ids.into_iter().collect(),
        revoked: false,
    }
}

fn row(
    machine: &str,
    state: &str,
    enrolled_at: Option<i64>,
    policy: Option<(u64, i64)>,
    last_fetch: Option<(i64, u64, Option<u64>)>,
) -> Value {
    json!({
        "machine_id": machine,
        "enrolled_at": enrolled_at,
        "policy_revision": policy.map(|(revision, _)| revision),
        "policy_expires_at": policy.map(|(_, expires_at)| expires_at),
        "last_fetch_at": last_fetch.map(|(at, _, _)| at),
        "last_fetched_license_revision": last_fetch.map(|(_, license, _)| license),
        "last_fetched_policy_revision": last_fetch.and_then(|(_, _, policy)| policy),
        "state": state,
    })
}

fn page(
    license: &LicenseTerms,
    enrolled: usize,
    rows: Vec<Value>,
    next_after: Option<&str>,
) -> Value {
    json!({
        "organization_id": license.organization_id,
        "license_revision": license.revision,
        "expires_at": license.expires_at,
        "max_machines": license.max_machines,
        "assigned": license.machine_ids.len(),
        "enrolled": enrolled,
        "machines": rows,
        "next_after": next_after,
    })
}

#[tokio::test]
async fn inventory_pages_licensed_ids_and_requires_scoped_read_access() {
    let fixture = Fixture::new();
    let app = fixture.router();
    let ids: Vec<_> = (0..27).map(|id| format!("machine-{id:02}")).collect();
    let primary = license(ORG, 30, ids.iter().cloned());
    let foreign = license(OTHER_ORG, 4, [ids[26].clone()]);
    fixture.install_license(&app, &primary, ADMIN).await;
    fixture.install_license(&app, &foreign, ADMIN_OTHER).await;
    enroll(&app, &ids[26], &SigningKey::from_bytes(&[33; 32])).await;

    let rows: Vec<_> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| {
            if index == 26 {
                row(id, "unavailable", Some(START), None, None)
            } else {
                row(id, "unenrolled", None, None, None)
            }
        })
        .collect();
    assert_eq!(
        inventory(&app, "").await,
        page(&primary, 1, rows[..25].to_vec(), Some(&ids[24]))
    );
    assert_eq!(
        inventory(&app, "?limit=1").await,
        page(&primary, 1, vec![rows[0].clone()], Some(&ids[0]))
    );
    assert_eq!(
        inventory(&app, "?limit=1&after=machine-00").await,
        page(&primary, 1, vec![rows[1].clone()], Some(&ids[1]))
    );
    assert_eq!(
        inventory(&app, "?limit=1&after=machine-00a").await,
        page(&primary, 1, vec![rows[1].clone()], Some(&ids[1]))
    );
    assert_eq!(
        inventory(&app, "?after=machine-24").await,
        page(&primary, 1, rows[25..].to_vec(), None)
    );
    assert_eq!(
        inventory(&app, "?limit=1&after=machine-25").await,
        page(&primary, 1, vec![rows[26].clone()], None)
    );
    assert_eq!(
        inventory(&app, "?after=machine-26").await,
        page(&primary, 1, vec![], None)
    );
    assert_eq!(
        send(
            &app,
            Method::GET,
            &format!("{INVENTORY}?limit=100"),
            Some(ADMIN),
            Value::Null,
            StatusCode::OK
        )
        .await,
        page(&primary, 1, rows, None)
    );
    for query in [
        "limit=0",
        "limit=101",
        "limit=-1",
        "limit=no",
        "limit=",
        "limit=1&limit=1",
        "after=",
        "after=bad%2Fid",
        "after=machine-00&after=machine-01",
        "limit=1&extra=oops",
    ] {
        send(
            &app,
            Method::GET,
            &format!("{INVENTORY}?{query}"),
            Some(READER),
            Value::Null,
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    for (token, code) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(OTHER), StatusCode::FORBIDDEN),
        (Some(PROVISIONER), StatusCode::FORBIDDEN),
    ] {
        send(&app, Method::GET, INVENTORY, token, Value::Null, code).await;
    }

    let foreign_path = format!("/v1/organizations/{OTHER_ORG}/machines");
    send(
        &app,
        Method::GET,
        &foreign_path,
        Some(READER),
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(
        send(
            &app,
            Method::GET,
            &foreign_path,
            Some(OTHER),
            Value::Null,
            StatusCode::OK
        )
        .await,
        page(
            &foreign,
            0,
            vec![row(&ids[26], "unenrolled", None, None, None)],
            None
        )
    );
    assert_eq!(
        send(
            &app,
            Method::GET,
            &format!("/v1/organizations/{MISSING_ORG}/machines"),
            Some(MISSING),
            Value::Null,
            StatusCode::UNPROCESSABLE_ENTITY
        )
        .await,
        json!({"error": "enterprise_or_lease_inactive"})
    );
}

#[tokio::test]
async fn inventory_tracks_successful_fetches_and_current_authority_across_restart() {
    const LIVE: &str = "live-machine";
    const RETIRED: &str = "retired-machine";
    const SPARE: &str = "spare-machine";
    const REPLACEMENT: &str = "replacement-machine";
    let fixture = Fixture::new();
    let app = fixture.router();
    let mut license = license(ORG, 4, [LIVE, RETIRED, SPARE].map(str::to_owned));
    fixture.install_license(&app, &license, ADMIN).await;
    let key = SigningKey::from_bytes(&[41; 32]);
    let new_key = SigningKey::from_bytes(&[42; 32]);
    let retired_key = SigningKey::from_bytes(&[43; 32]);
    enroll(&app, LIVE, &key).await;
    enroll(&app, RETIRED, &retired_key).await;
    let live = |state, policy, last| row(LIVE, state, Some(START), policy, last);
    let spare = row(SPARE, "unenrolled", None, None, None);
    assert_eq!(
        inventory(&app, "?limit=1").await,
        page(
            &license,
            2,
            vec![live("unavailable", None, None)],
            Some(LIVE)
        )
    );

    let mut lease = PolicyLease {
        schema: 1,
        organization_id: ORG.into(),
        machine_id: LIVE.into(),
        license_id: license.license_id.clone(),
        license_revision: 1,
        revision: 1,
        issued_at: fixture.at(1),
        expires_at: START + 30,
        rules: vec![Rule {
            subject: "fixture-private-subject".into(),
            action: "workspace_create".into(),
            resource: "repo/fixture-private-repository/workspace".into(),
            effect: Effect::Allow,
        }],
        restrictions: vec![],
    };
    fixture.install_policy(&app, &lease).await;
    let policy1 = Some((1, lease.expires_at));
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        live("pending", policy1, None)
    );

    let first_at = fixture.at(2);
    let original = MachineProof::sign(ORG, LIVE, &key, first_at).unwrap();
    assert!(fetch(&app, LIVE, &original, StatusCode::OK).await["signed_policy"].is_string());
    let expected = live("served", policy1, Some((first_at, 1, Some(1))));
    assert_eq!(inventory(&app, "?limit=1").await["machines"][0], expected);

    let now = fixture.at(3);
    fetch(&app, LIVE, &original, StatusCode::UNAUTHORIZED).await;
    let wrong = MachineProof::sign(ORG, LIVE, &new_key, now).unwrap();
    fetch(&app, LIVE, &wrong, StatusCode::UNAUTHORIZED).await;
    assert_eq!(inventory(&app, "?limit=1").await["machines"][0], expected);
    drop(app);
    let app = fixture.router();
    fetch(&app, LIVE, &original, StatusCode::UNAUTHORIZED).await;
    assert_eq!(inventory(&app, "?limit=1").await["machines"][0], expected);

    lease.revision = 2;
    lease.issued_at = fixture.at(4);
    lease.expires_at = START + 40;
    fixture.install_policy(&app, &lease).await;
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        live(
            "pending",
            Some((2, lease.expires_at)),
            Some((first_at, 1, Some(1)))
        )
    );

    let now = fixture.at(5);
    license.revision = 2;
    assert!(license.machine_ids.remove(RETIRED));
    assert!(license.machine_ids.insert(REPLACEMENT.into()));
    fixture.install_license(&app, &license, ADMIN).await;
    let former = MachineProof::sign(ORG, RETIRED, &retired_key, now).unwrap();
    fetch(&app, RETIRED, &former, StatusCode::UNAUTHORIZED).await;
    let replacement = row(REPLACEMENT, "unenrolled", None, None, None);
    assert_eq!(
        inventory(&app, "").await,
        page(
            &license,
            1,
            vec![
                live("unavailable", None, Some((first_at, 1, Some(1)))),
                replacement.clone(),
                spare.clone()
            ],
            None
        )
    );

    let license_only_at = fixture.at(6);
    let license_only = MachineProof::sign(ORG, LIVE, &key, license_only_at).unwrap();
    assert!(fetch(&app, LIVE, &license_only, StatusCode::OK).await["signed_policy"].is_null());
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        live("unavailable", None, Some((license_only_at, 2, None)))
    );

    lease.revision = 3;
    lease.license_revision = 2;
    lease.issued_at = fixture.at(7);
    lease.expires_at = LEASE_END;
    fixture.install_policy(&app, &lease).await;
    let policy3 = Some((3, LEASE_END));
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        live("pending", policy3, Some((license_only_at, 2, None)))
    );
    let now = fixture.at(8);
    let current = MachineProof::sign(ORG, LIVE, &key, now).unwrap();
    fetch(&app, LIVE, &current, StatusCode::OK).await;
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        live("served", policy3, Some((now, 2, Some(3))))
    );

    fixture.at(9);
    assert_eq!(
        send(
            &app,
            Method::DELETE,
            &format!("{INVENTORY}/{LIVE}/enrollment"),
            Some(ADMIN),
            Value::Null,
            StatusCode::OK
        )
        .await,
        json!(true)
    );
    assert_eq!(
        inventory(&app, "").await,
        page(
            &license,
            0,
            vec![
                row(LIVE, "unenrolled", None, None, None),
                replacement,
                spare
            ],
            None
        )
    );

    let enrolled_at = fixture.at(10);
    enroll(&app, LIVE, &new_key).await;
    let invalidated = MachineProof::sign(ORG, LIVE, &key, enrolled_at).unwrap();
    fetch(&app, LIVE, &invalidated, StatusCode::UNAUTHORIZED).await;
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        row(LIVE, "pending", Some(enrolled_at), policy3, None)
    );
    let served_at = fixture.at(11);
    let fresh = MachineProof::sign(ORG, LIVE, &new_key, served_at).unwrap();
    fetch(&app, LIVE, &fresh, StatusCode::OK).await;
    let last = Some((served_at, 2, Some(3)));
    fixture.at(LEASE_END - START - 1);
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        row(LIVE, "served", Some(enrolled_at), policy3, last)
    );
    fixture.at(LEASE_END - START);
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        row(LIVE, "unavailable", Some(enrolled_at), None, last)
    );
    fixture.at(LICENSE_END - START - 1);
    assert_eq!(
        inventory(&app, "?limit=1").await["machines"][0],
        row(LIVE, "unavailable", Some(enrolled_at), None, last)
    );
    fixture.at(LICENSE_END - START);
    assert_eq!(
        send(
            &app,
            Method::GET,
            INVENTORY,
            Some(READER),
            Value::Null,
            StatusCode::UNPROCESSABLE_ENTITY
        )
        .await,
        json!({"error":"enterprise_or_lease_inactive"})
    );
}
