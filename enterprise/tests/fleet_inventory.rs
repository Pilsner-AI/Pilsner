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
            ScopedCredential::new(org.into(), role, &format!("{:x}", Sha256::digest(token)))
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
        && (method == Method::GET && path != AUDIT || matches!(path, PREVIEW | ROLLOUT))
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
