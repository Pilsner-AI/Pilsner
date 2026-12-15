use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    enrollment::{EnrollmentProof, enrollment_message},
    gate::{Access, Action, Gate, ManagedRequest},
    http::{Management, Role, ScopedCredential},
    license::{LicenseTerms, LicenseVerifier},
    policy::{Effect, PolicyLease, PolicyVerifier, Rule},
    signed_envelope, signing_message,
    store::{AuditEvent, Store},
};
use reqwest::{Client, Method};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

const START: i64 = 2_000_000_000;
const LEASE_END: i64 = START + 60;
const LICENSE_END: i64 = START + 120;
const ORG: &str = "fixture-organization";
const MACHINE: &str = "fixture-machine";
const SUBJECT: &str = "fixture-operator";
const ORG_PATH: &str = "/v1/organizations/fixture-organization";
const MACHINE_PATH: &str = "/v1/organizations/fixture-organization/machines/fixture-machine";
const ADMIN: &str = "synthetic-http-lifecycle-administrator-token";
const READER: &str = "synthetic-http-lifecycle-reader-token";
const OTHER: &str = "synthetic-http-lifecycle-other-organization";
const RESOURCE: &str = "repo/fixture-private-repository/workspace";

struct Service {
    url: String,
    task: JoinHandle<()>,
}

impl Service {
    async fn start(router: Router) -> Self {
        let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", local.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(local, router).await.unwrap() });
        Self { url, task }
    }

    async fn json(
        &self,
        client: &Client,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
        expected: StatusCode,
    ) -> Value {
        let mut call = client.request(method.clone(), format!("{}{path}", self.url));
        if let Some(value) = token {
            call = call.bearer_auth(value);
        }
        if let Some(value) = body {
            call = call.json(&value);
        }
        let response = call.send().await.unwrap();
        assert_eq!(response.status(), expected, "{method} {path}");
        response.json().await.unwrap()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn envelope(kind: Domain, key_id: &str, key: &SigningKey, terms: &impl Serialize) -> String {
    let content = serde_json::to_vec(terms).unwrap();
    let signature = key.sign(&signing_message(kind, key_id, &content).unwrap());
    signed_envelope(key_id, &content, &signature.to_bytes()).unwrap()
}

fn scoped(org: &str, role: Role, raw: &str) -> ScopedCredential {
    ScopedCredential::new(org.into(), role, &format!("{:x}", Sha256::digest(raw))).unwrap()
}

fn open(path: &Path, license: &SigningKey, policy: &SigningKey) -> Store {
    let keys = |id: &str, signer: &SigningKey| {
        BTreeMap::from([(id.into(), signer.verifying_key().to_bytes())])
    };
    Store::open(
        path,
        LicenseVerifier::new(keys("license-fixture", license)).unwrap(),
        PolicyVerifier::new(keys("policy-fixture", policy), None).unwrap(),
    )
    .unwrap()
}

fn management(store: Store, time: Arc<AtomicI64>) -> Router {
    Management::with_clock(
        Arc::new(store),
        vec![
            scoped(ORG, Role::Administrator, ADMIN),
            scoped(ORG, Role::Reader, READER),
            scoped("other-organization", Role::Reader, OTHER),
        ],
        move || time.load(SeqCst),
    )
    .unwrap()
    .router()
}

#[derive(Default)]
struct Collector {
    fail_once: AtomicBool,
    records: Mutex<Vec<AuditEvent>>,
}

#[tokio::test]
async fn enrolled_machine_uses_signed_policy_and_admin_approval_and_audit_is_ingested() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("management.sqlite");
    let license_key = SigningKey::from_bytes(&[31; 32]);
    let policy_key = SigningKey::from_bytes(&[32; 32]);
    let machine_key = SigningKey::from_bytes(&[33; 32]);
    let time = Arc::new(AtomicI64::new(START));
    let api = Service::start(management(
        open(&db, &license_key, &policy_key),
        time.clone(),
    ))
    .await;
    let local = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let license = LicenseTerms {
        schema: 1,
        license_id: "fixture-license".into(),
        organization_id: ORG.into(),
        revision: 1,
        not_before: START,
        expires_at: LICENSE_END,
        max_machines: 1,
        machine_ids: BTreeSet::from([MACHINE.into()]),
        revoked: false,
    };
    let license_json =
        json!({"signed":envelope(Domain::License,"license-fixture",&license_key,&license)});
    let license_route = format!("{ORG_PATH}/license");
    api.json(
        &local,
        Method::PUT,
        &license_route,
        Some(READER),
        Some(license_json.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    api.json(
        &local,
        Method::PUT,
        &license_route,
        Some(ADMIN),
        Some(license_json),
        StatusCode::OK,
    )
    .await;

    let enrollment_route = format!("{MACHINE_PATH}/enrollment");
    let minted = api
        .json(
            &local,
            Method::POST,
            &enrollment_route,
            Some(ADMIN),
            Some(json!({"seconds":30})),
            StatusCode::OK,
        )
        .await;
    let token = minted["token"].as_str().unwrap();
    let public = machine_key.verifying_key().to_bytes();
    let proof = EnrollmentProof {
        token: token.into(),
        public_key: public.iter().map(|byte| format!("{byte:02x}")).collect(),
        signature: URL_SAFE_NO_PAD.encode(
            machine_key
                .sign(&enrollment_message(ORG, MACHINE, token, &public).unwrap())
                .to_bytes(),
        ),
    };
    let mut wrong = proof.clone();
    wrong.signature = URL_SAFE_NO_PAD.encode(
        policy_key
            .sign(&enrollment_message(ORG, MACHINE, token, &public).unwrap())
            .to_bytes(),
    );
    api.json(
        &local,
        Method::PUT,
        &enrollment_route,
        None,
        Some(json!(wrong)),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let enrolled = api
        .json(
            &local,
            Method::PUT,
            &enrollment_route,
            None,
            Some(json!(proof)),
            StatusCode::OK,
        )
        .await;
    assert_eq!(enrolled["public_key"], proof.public_key);
    api.json(
        &local,
        Method::PUT,
        &enrollment_route,
        None,
        Some(json!(proof)),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let identity_route = format!("{MACHINE_PATH}/identity");
    assert_eq!(
        api.json(
            &local,
            Method::GET,
            &identity_route,
            Some(READER),
            None,
            StatusCode::OK
        )
        .await,
        enrolled
    );
    api.json(
        &local,
        Method::GET,
        &identity_route,
        Some(OTHER),
        None,
        StatusCode::FORBIDDEN,
    )
    .await;

    let signed_policy = PolicyLease {
        schema: 1,
        organization_id: ORG.into(),
        machine_id: MACHINE.into(),
        license_id: license.license_id,
        license_revision: 1,
        revision: 1,
        issued_at: START,
        expires_at: LEASE_END,
        rules: vec![
            Rule {
                subject: SUBJECT.into(),
                action: "workspace_setup".into(),
                resource: RESOURCE.into(),
                effect: Effect::Allow,
            },
            Rule {
                subject: SUBJECT.into(),
                action: "permission_grant".into(),
                resource: RESOURCE.into(),
                effect: Effect::Allow,
            },
        ],
        restrictions: Vec::new(),
    };
    let policy_route = format!("{MACHINE_PATH}/policy");
    let wrong_domain = envelope(
        Domain::License,
        "policy-fixture",
        &policy_key,
        &signed_policy,
    );
    api.json(
        &local,
        Method::PUT,
        &policy_route,
        Some(ADMIN),
        Some(json!({"signed":wrong_domain})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let lease = envelope(
        Domain::PolicyLease,
        "policy-fixture",
        &policy_key,
        &signed_policy,
    );
    api.json(
        &local,
        Method::PUT,
        &policy_route,
        Some(ADMIN),
        Some(json!({"signed":lease})),
        StatusCode::OK,
    )
    .await;
    let evaluate = format!("{MACHINE_PATH}/evaluate");
    let check = json!({"subject":SUBJECT,"action":"workspace_setup","resource":RESOURCE});
    assert_eq!(
        api.json(
            &local,
            Method::POST,
            &evaluate,
            Some(READER),
            Some(check.clone()),
            StatusCode::OK
        )
        .await,
        "allow"
    );

    // The installed host opens the same SQLite database independently of management HTTP.
    let host = open(&db, &license_key, &policy_key);
    let groups = BTreeSet::new();
    let gate = Gate::new(&host, ORG, MACHINE);
    let approval_route = format!("{MACHINE_PATH}/approvals");
    let scope = json!({"scope":{"subject":SUBJECT,"repository":"fixture-private-repository","action":"permission_grant","resource":RESOURCE},"seconds":20});
    api.json(
        &local,
        Method::POST,
        &approval_route,
        Some(READER),
        Some(scope.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    let grant = api
        .json(
            &local,
            Method::POST,
            &approval_route,
            Some(ADMIN),
            Some(scope),
            StatusCode::OK,
        )
        .await;
    let approval = grant["token"].as_str().unwrap();
    let request = ManagedRequest {
        subject: SUBJECT,
        groups: &groups,
        repository: Some("fixture-private-repository"),
        action: Action::PermissionGrant,
        resource: RESOURCE,
    };
    assert_eq!(
        gate.managed_with_approval(START, &request, Some(approval)),
        Access::AllowManaged
    );
    assert_eq!(
        gate.managed_with_approval(START, &request, Some(approval)),
        Access::LiveApprovalRequired
    );
    let read_route = format!("{ORG_PATH}/audit");
    api.json(
        &local,
        Method::GET,
        &read_route,
        Some(OTHER),
        None,
        StatusCode::FORBIDDEN,
    )
    .await;
    let retention = format!("{ORG_PATH}/audit-policy");
    api.json(
        &local,
        Method::PUT,
        &retention,
        Some(ADMIN),
        Some(json!({
            "retention_days":10,"redact_identifiers":true,"pseudonymous_context":false
        })),
        StatusCode::OK,
    )
    .await;

    drop(api);
    let api = Service::start(management(
        open(&db, &license_key, &policy_key),
        time.clone(),
    ))
    .await;
    assert_eq!(
        api.json(
            &local,
            Method::GET,
            &identity_route,
            Some(READER),
            None,
            StatusCode::OK
        )
        .await,
        enrolled
    );
    time.store(LEASE_END, SeqCst);
    assert_eq!(
        api.json(
            &local,
            Method::POST,
            &evaluate,
            Some(READER),
            Some(check),
            StatusCode::OK
        )
        .await,
        "lease_unavailable"
    );
    assert_eq!(gate.managed(LEASE_END, &request), Access::DenyManaged);
    let status_route = format!("{MACHINE_PATH}/license");
    assert_eq!(
        api.json(
            &local,
            Method::GET,
            &status_route,
            Some(READER),
            None,
            StatusCode::OK
        )
        .await["edition"],
        "enterprise"
    );

    time.store(LICENSE_END, SeqCst);
    let expiry = api
        .json(
            &local,
            Method::GET,
            &status_route,
            Some(READER),
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(expiry["edition"], "community");
    assert_eq!(expiry["reason"], "expired");
    assert_eq!(
        gate.managed(LICENSE_END, &request),
        Access::UseCommunityAuthorization
    );

    let collector = Arc::new(Collector {
        fail_once: AtomicBool::new(true),
        ..Default::default()
    });
    let receiver =
        Service::start(
            Router::new()
                .route(
                    "/ingest",
                    post(
                        |State(collector): State<Arc<Collector>>,
                         Json(page): Json<Vec<AuditEvent>>| async move {
                            if collector.fail_once.swap(false, SeqCst) {
                                return StatusCode::SERVICE_UNAVAILABLE;
                            }
                            collector.records.lock().unwrap().extend(page);
                            StatusCode::NO_CONTENT
                        },
                    ),
                )
                .with_state(collector.clone()),
        )
        .await;
    let mut checkpoint = 0;
    let mut first_rejected = None;
    loop {
        let response = api
            .json(
                &local,
                Method::GET,
                &format!("{read_route}?after={checkpoint}&limit=2"),
                Some(READER),
                None,
                StatusCode::OK,
            )
            .await;
        let page: Vec<AuditEvent> = serde_json::from_value(response).unwrap();
        let Some(last) = page.last() else {
            break;
        };
        if let Some(expected) = first_rejected.take() {
            assert_eq!(page, expected);
        }
        let sink = local
            .post(format!("{}/ingest", receiver.url))
            .json(&page)
            .send()
            .await
            .unwrap();
        if sink.status() == StatusCode::SERVICE_UNAVAILABLE {
            first_rejected = Some(page);
            assert_eq!(checkpoint, 0);
            continue;
        }
        assert_eq!(sink.status(), StatusCode::NO_CONTENT);
        checkpoint = last.sequence;
    }
    let output = collector.records.lock().unwrap();
    assert!(
        output
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    assert!(output.iter().any(|event| event.kind == "machine_enrolled"));
    assert!(output.iter().any(|event| event.kind == "policy_installed"));
    assert!(
        output
            .iter()
            .any(|event| event.decision.as_deref() == Some("approved_live"))
    );
    assert!(output.iter().all(|event| event.organization_id == ORG
        && event.machine_id.is_none()
        && event.object_id.is_none()));
    let exported = serde_json::to_string(&*output).unwrap();
    for confidential in [
        SUBJECT,
        RESOURCE,
        MACHINE,
        token,
        approval,
        proof.public_key.as_str(),
    ] {
        assert!(!exported.contains(confidential));
    }
}
