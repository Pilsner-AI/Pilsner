use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    enrollment::{EnrollmentProof, enrollment_message},
    fleet::{self, MachineClient, MachineProof, PolicyBundle, RefreshLock, RefreshSchedule},
    gate::{Access, Action, Gate, ManagedRequest},
    http::{Management, Role, ScopedCredential},
    license::{LicenseTerms, LicenseVerifier},
    policy::{Decision, Effect, PolicyLease, PolicyVerifier, Rule},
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
    ScopedCredential::new(
        org.into(),
        role,
        &base16ct::lower::encode_string(&Sha256::digest(raw)),
    )
    .unwrap()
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
async fn scheduled_fleet_refresh_recovers_and_chooses_a_delay_before_expiry() {
    let directory = tempfile::tempdir().unwrap();
    let license_key = SigningKey::from_bytes(&[61; 32]);
    let policy_key = SigningKey::from_bytes(&[62; 32]);
    let machine_key = SigningKey::from_bytes(&[63; 32]);
    let central = open(&directory.path().join("central"), &license_key, &policy_key);
    let host = Arc::new(open(
        &directory.path().join("host"),
        &license_key,
        &policy_key,
    ));
    let now = pilsner_enterprise::http::utc_seconds();
    let license = LicenseTerms {
        schema: 1,
        license_id: "fixture-fleet".into(),
        organization_id: ORG.into(),
        revision: 1,
        not_before: now - 60,
        expires_at: now + 300,
        max_machines: 1,
        machine_ids: BTreeSet::from([MACHINE.into()]),
        revoked: false,
    };
    let mut policy = PolicyLease {
        schema: 1,
        organization_id: ORG.into(),
        machine_id: MACHINE.into(),
        license_id: license.license_id.clone(),
        license_revision: 1,
        revision: 1,
        issued_at: now - 30,
        expires_at: now - 1,
        rules: vec![Rule {
            subject: SUBJECT.into(),
            action: "workspace_create".into(),
            resource: RESOURCE.into(),
            effect: Effect::Allow,
        }],
        restrictions: vec![],
    };
    let lic = envelope(Domain::License, "license-fixture", &license_key, &license);
    let signed =
        |policy: &PolicyLease| envelope(Domain::PolicyLease, "policy-fixture", &policy_key, policy);
    host.install_license(ORG, &lic, now - 20).unwrap();
    host.install_policy(ORG, MACHINE, &signed(&policy), now - 20)
        .unwrap();
    central.install_license(ORG, &lic, now).unwrap();
    policy.revision = 2;
    policy.issued_at = now;
    let renewed_until = now + 120;
    policy.expires_at = renewed_until;
    central
        .install_policy(ORG, MACHINE, &signed(&policy), now)
        .unwrap();
    let token = central.mint_enrollment(ORG, MACHINE, 60, now).unwrap();
    let public = machine_key.verifying_key().to_bytes();
    central
        .complete_enrollment(
            ORG,
            MACHINE,
            &EnrollmentProof {
                public_key: public.iter().map(|byte| format!("{byte:02x}")).collect(),
                signature: URL_SAFE_NO_PAD.encode(
                    machine_key
                        .sign(&enrollment_message(ORG, MACHINE, &token, &public).unwrap())
                        .to_bytes(),
                ),
                token,
            },
            now,
        )
        .unwrap();
    let service = Management::new(
        Arc::new(central),
        vec![scoped(ORG, Role::Administrator, ADMIN)],
    )
    .unwrap()
    .router();
    let offline = Arc::new(AtomicBool::new(true));
    let simulated = offline.clone();
    let app = service.layer(axum::middleware::from_fn(
        move |req: axum::extract::Request, next: axum::middleware::Next| {
            let simulated = simulated.clone();
            async move {
                use axum::response::IntoResponse as _;
                if simulated.load(SeqCst) {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    next.run(req).await
                }
            }
        },
    ));
    let service = Service::start(app).await;
    let client = MachineClient::new(&service.url, ORG, MACHINE, machine_key).unwrap();
    let (send, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let refreshed_host = host.clone();
    let task = tokio::spawn(async move {
        RefreshSchedule::new(300, 2)
            .unwrap()
            .run(
                &client,
                refreshed_host,
                async {
                    let _ = stopped.await;
                },
                |event| {
                    send.send(event).unwrap();
                    Ok(())
                },
            )
            .await
    });
    for delay in [1, 2, 2] {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(event.outcome.is_err());
        assert_eq!(event.next_attempt.as_secs(), delay);
    }
    assert_eq!(
        host.evaluate(ORG, MACHINE, SUBJECT, "workspace_create", RESOURCE, now)
            .unwrap(),
        Decision::LeaseUnavailable
    );
    offline.store(false, SeqCst);
    // The next retry sleeps for two seconds, then has an eight-second HTTP
    // budget and commits the verified replacement before reporting success.
    let healthy = tokio::time::timeout(Duration::from_secs(20), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!((1..=60).contains(&healthy.next_attempt.as_secs()));
    let revisions = healthy.outcome.unwrap();
    assert_eq!(revisions.policy_revision, Some(2));
    assert_eq!(revisions.policy_expires_at, Some(renewed_until));
    assert_eq!(
        host.evaluate(ORG, MACHINE, SUBJECT, "workspace_create", RESOURCE, now)
            .unwrap(),
        Decision::Allow
    );
    assert_eq!(
        host.evaluate(
            ORG,
            MACHINE,
            SUBJECT,
            "workspace_create",
            RESOURCE,
            renewed_until
        )
        .unwrap(),
        Decision::LeaseUnavailable
    );
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn cancelling_a_pending_fetch_stops_without_a_second_request() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local");
    let key = SigningKey::from_bytes(&[74; 32]);
    let store = Arc::new(open(&path, &key, &key));
    let lock = RefreshLock::acquire(&path).unwrap();
    assert!(RefreshLock::acquire(&path).is_err());
    let started = Arc::new(tokio::sync::Semaphore::new(0));
    let observed = started.clone();
    let app = Router::new().fallback(move || {
        let observed = observed.clone();
        async move {
            observed.add_permits(1);
            std::future::pending::<StatusCode>().await
        }
    });
    let service = Service::start(app).await;
    let client = MachineClient::new(&service.url, ORG, MACHINE, key).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        RefreshSchedule::new(2, 2)
            .unwrap()
            .run(
                &client,
                store,
                async {
                    let _ = stopped.await;
                },
                |_| panic!("cancelled attempt must not reconcile"),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(started.available_permits(), 0);
    drop(lock);
    assert!(RefreshLock::acquire(&path).is_ok());
}

#[tokio::test]
async fn fleet_requires_an_enrolled_key_and_cached_policy_expires_during_outage() {
    let temporary = tempfile::tempdir().unwrap();
    let central = temporary.path().join("fleet.sqlite");
    let local = temporary.path().join("machine.sqlite");
    let license_key = SigningKey::from_bytes(&[41; 32]);
    let policy_key = SigningKey::from_bytes(&[42; 32]);
    let machine = SigningKey::from_bytes(&[43; 32]);
    let server = || open(&central, &license_key, &policy_key);
    let host = || open(&local, &license_key, &policy_key);
    let clock = Arc::new(AtomicI64::new(START));
    let management_router = || management(server(), clock.clone());
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let path = format!("{MACHINE_PATH}/policy/fetch");

    let mut license = LicenseTerms {
        schema: 1,
        license_id: "fixture-fleet".into(),
        organization_id: ORG.into(),
        revision: 1,
        not_before: START,
        expires_at: LICENSE_END,
        max_machines: 1,
        machine_ids: BTreeSet::from([MACHINE.into()]),
        revoked: false,
    };
    let sign_license = |license: &LicenseTerms| {
        envelope(Domain::License, "license-fixture", &license_key, license)
    };
    let mut policy = PolicyLease {
        schema: 1,
        organization_id: ORG.into(),
        machine_id: MACHINE.into(),
        license_id: license.license_id.clone(),
        license_revision: 1,
        revision: 1,
        issued_at: START,
        expires_at: LEASE_END,
        rules: vec![Rule {
            subject: SUBJECT.into(),
            action: "workspace_create".into(),
            resource: RESOURCE.into(),
            effect: Effect::Allow,
        }],
        restrictions: vec![],
    };
    let sign_policy =
        |policy: &PolicyLease| envelope(Domain::PolicyLease, "policy-fixture", &policy_key, policy);
    let issuer = server();
    issuer
        .install_license(ORG, &sign_license(&license), START)
        .unwrap();
    issuer
        .install_policy(ORG, MACHINE, &sign_policy(&policy), START)
        .unwrap();
    let token = issuer.mint_enrollment(ORG, MACHINE, 60, START).unwrap();
    let public = machine.verifying_key().to_bytes();
    issuer
        .complete_enrollment(
            ORG,
            MACHINE,
            &EnrollmentProof {
                public_key: public.iter().map(|byte| format!("{byte:02x}")).collect(),
                signature: URL_SAFE_NO_PAD.encode(
                    machine
                        .sign(&enrollment_message(ORG, MACHINE, &token, &public).unwrap())
                        .to_bytes(),
                ),
                token,
            },
            START,
        )
        .unwrap();
    drop(issuer);

    let api = Service::start(management_router()).await;
    let body = |key, time| {
        serde_json::to_value(MachineProof::sign(ORG, MACHINE, key, time).unwrap()).unwrap()
    };
    let proof = body(&machine, START);
    let foreign = path.replace(ORG, "another-organization");
    for (route, value) in [
        (path.as_str(), body(&policy_key, START)),
        (path.as_str(), body(&machine, START - 61)),
        (path.as_str(), body(&machine, START + 61)),
        (foreign.as_str(), proof.clone()),
    ] {
        api.json(
            &http,
            Method::POST,
            route,
            Some(ADMIN),
            Some(value),
            StatusCode::UNAUTHORIZED,
        )
        .await;
    }
    let received = http
        .post(format!("{}{}", api.url, path))
        .json(&proof)
        .send()
        .await
        .unwrap();
    assert_eq!(received.status(), StatusCode::OK);
    assert_eq!(received.headers()["cache-control"], "no-store");
    let original: PolicyBundle = received.json().await.unwrap();
    assert!(original.signed_policy.is_some());
    let status = host()
        .reconcile_machine_policy(ORG, MACHINE, &original, START)
        .unwrap();
    assert_eq!(status.policy_revision, Some(1));
    let decision = |time| {
        host()
            .evaluate(ORG, MACHINE, SUBJECT, "workspace_create", RESOURCE, time)
            .unwrap()
    };
    assert_eq!(decision(START), Decision::Allow);

    let offline_origin = api.url.clone();
    let Service { task, .. } = &api;
    task.abort();
    while !task.is_finished() {
        tokio::task::yield_now().await;
    }
    assert!(
        fleet::fetch(&offline_origin, ORG, MACHINE, &machine, START + 30)
            .await
            .is_err()
    );
    assert_eq!(decision(LEASE_END - 1), Decision::Allow);
    assert_eq!(decision(LEASE_END), Decision::LeaseUnavailable);
    assert_eq!(decision(LICENSE_END), Decision::Community);

    let api = Service::start(management_router()).await;
    api.json(
        &http,
        Method::POST,
        &path,
        None,
        Some(proof),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    license.revision = 2;
    license.expires_at += 60;
    server()
        .install_license(ORG, &sign_license(&license), START + 10)
        .unwrap();
    clock.store(START + 10, SeqCst);
    let renewed = fleet::fetch(&api.url, ORG, MACHINE, &machine, START + 10)
        .await
        .unwrap();
    assert!(renewed.signed_policy.is_none());
    let wrong = PolicyBundle {
        signed_license: renewed.signed_license.clone(),
        signed_policy: original.signed_policy.clone(),
    };
    assert!(
        host()
            .reconcile_machine_policy(ORG, MACHINE, &wrong, START + 10)
            .is_err()
    );
    assert_eq!(
        host()
            .license_status(ORG, MACHINE, START + 10)
            .unwrap()
            .revision,
        Some(1)
    );
    assert_eq!(decision(START + 10), Decision::Allow);
    let status = host()
        .reconcile_machine_policy(ORG, MACHINE, &renewed, START + 10)
        .unwrap();
    assert_eq!(status.license.revision, Some(2));
    assert!(status.policy_revision.is_none());
    assert_eq!(decision(START + 10), Decision::LeaseUnavailable);
    assert!(
        host()
            .reconcile_machine_policy(ORG, MACHINE, &original, START + 10)
            .is_err()
    );

    policy.revision = 2;
    policy.license_revision = 2;
    policy.rules[0].effect = Effect::Deny;
    server()
        .install_policy(ORG, MACHINE, &sign_policy(&policy), START + 10)
        .unwrap();
    let revised = fleet::fetch(&api.url, ORG, MACHINE, &machine, START + 10)
        .await
        .unwrap();
    assert_eq!(
        host()
            .reconcile_machine_policy(ORG, MACHINE, &revised, START + 10)
            .unwrap()
            .policy_revision,
        Some(2)
    );
    assert_eq!(decision(START + 10), Decision::Deny);
    server().reset_enrollment(ORG, MACHINE, START + 10).unwrap();
    assert!(
        fleet::fetch(&api.url, ORG, MACHINE, &machine, START + 10)
            .await
            .is_err()
    );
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
    let boundary_events = host.audit_events(ORG, 0, 100).unwrap();
    for route in [&enrollment_route, &approval_route] {
        api.json(
            &local,
            Method::DELETE,
            route,
            Some(ADMIN),
            None,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    api.json(
        &local,
        Method::PUT,
        &retention,
        Some(ADMIN),
        Some(json!({"retention_days":1,"redact_identifiers":false,"pseudonymous_context":true})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(host.audit_events(ORG, 0, 100).unwrap(), boundary_events);
    let saved = host.audit_policy(ORG).unwrap();
    assert_eq!(saved.retention_days, 10);
    assert!(saved.redact_identifiers && !saved.pseudonymous_context);
    // Inspect the enrollment at the previous valid instant without reactivating the service.
    let identity = host
        .machine_identity(ORG, MACHINE, LICENSE_END - 1)
        .unwrap()
        .unwrap();
    assert_eq!(identity.public_key, proof.public_key);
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

#[tokio::test]
async fn audit_holds_preserve_overlapping_ranges_across_prune_export_and_restart() {
    use pilsner_enterprise::identity::Principal;

    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("audit-holds.sqlite");
    let license_key = SigningKey::from_bytes(&[69; 32]);
    let policy_key = SigningKey::from_bytes(&[70; 32]);
    let restart = || open(&path, &license_key, &policy_key);
    let store = restart();
    const OTHER_ORG: &str = "other-organization";
    const AGED: i64 = START + 2 * 86_400;
    for org in [ORG, OTHER_ORG] {
        let terms = LicenseTerms {
            schema: 1,
            license_id: "hold-fixture".into(),
            organization_id: org.into(),
            revision: 1,
            not_before: START - 1,
            expires_at: AGED + 10,
            max_machines: 1,
            machine_ids: BTreeSet::from([MACHINE.into()]),
            revoked: false,
        };
        store
            .install_license(
                org,
                &envelope(Domain::License, "license-fixture", &license_key, &terms),
                START,
            )
            .unwrap();
    }
    let event_for = |store: &Store, org, name: &str, at| {
        let user = store
            .put_user(
                org,
                None,
                Principal {
                    id: String::new(),
                    user_name: name.into(),
                    display_name: None,
                    external_id: None,
                    active: true,
                },
                at,
            )
            .unwrap();
        store
            .audit_events(org, 0, 100)
            .unwrap()
            .into_iter()
            .find(|event| event.object_id.as_deref() == Some(&user.id))
            .unwrap()
    };
    let first = event_for(&store, ORG, "first", START);
    let outside = event_for(&store, OTHER_ORG, "outside", START);
    let second = event_for(&store, ORG, "second", START);
    assert!(first.sequence < outside.sequence && outside.sequence < second.sequence);
    drop(store);

    // Reopen a database whose existing audit tables predate the hold schema.
    let prior_schema = rusqlite::Connection::open(&path).unwrap();
    prior_schema
        .execute_batch(
            "DROP TRIGGER audit_hold_delete_guard;
         DROP TABLE audit_holds;",
        )
        .unwrap();
    drop(prior_schema);
    let time = Arc::new(AtomicI64::new(START + 1));
    let local = Client::builder().no_proxy().build().unwrap();
    let api = Service::start(management(restart(), time.clone())).await;
    let holds = format!("{ORG_PATH}/audit-holds");
    let a = format!("{holds}/case-a");
    let b = format!("{holds}/case-b");
    let a_range = json!({"first_sequence":first.sequence,"last_sequence":second.sequence});
    let b_range = json!({"first_sequence":second.sequence});
    for token in [READER, OTHER] {
        api.json(
            &local,
            Method::PUT,
            &a,
            Some(token),
            Some(a_range.clone()),
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    api.json(
        &local,
        Method::PUT,
        &a,
        Some(ADMIN),
        Some(json!({"first_sequence":second.sequence,"last_sequence":first.sequence})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let placed = api
        .json(
            &local,
            Method::PUT,
            &a,
            Some(ADMIN),
            Some(a_range.clone()),
            StatusCode::OK,
        )
        .await;
    assert_eq!(placed["first_sequence"], first.sequence);
    assert_eq!(placed["last_sequence"], second.sequence);
    assert_eq!(placed["placed_at"], START + 1);
    assert!(placed["released_at"].is_null());
    assert_eq!(
        api.json(
            &local,
            Method::PUT,
            &a,
            Some(ADMIN),
            Some(a_range.clone()),
            StatusCode::OK
        )
        .await,
        placed
    );
    api.json(
        &local,
        Method::PUT,
        &a,
        Some(ADMIN),
        Some(b_range.clone()),
        StatusCode::CONFLICT,
    )
    .await;
    let open_ended = api
        .json(
            &local,
            Method::PUT,
            &b,
            Some(ADMIN),
            Some(b_range),
            StatusCode::OK,
        )
        .await;
    assert!(open_ended["last_sequence"].is_null());
    let future = event_for(&restart(), ORG, "future", START + 2);
    assert!(future.sequence > second.sequence);

    // Old versions delete the child row and parent within the same prune transaction.
    let mut legacy = rusqlite::Connection::open(&path).unwrap();
    let tx = legacy.transaction().unwrap();
    tx.execute(
        "DELETE FROM audit_targets WHERE sequence=?1",
        [first.sequence],
    )
    .unwrap();
    let error = tx
        .execute("DELETE FROM audit WHERE sequence=?1", [first.sequence])
        .unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );
    tx.rollback().unwrap();
    drop(legacy);

    time.store(AGED, SeqCst);
    let policy =
        json!({"retention_days":1,"redact_identifiers":false,"pseudonymous_context":false});
    api.json(
        &local,
        Method::PUT,
        &format!("{ORG_PATH}/audit-policy"),
        Some(ADMIN),
        Some(policy),
        StatusCode::OK,
    )
    .await;
    let sibling = restart();
    sibling
        .set_audit_policy(
            OTHER_ORG,
            pilsner_enterprise::audit_policy::AuditPolicy {
                retention_days: 1,
                ..Default::default()
            },
            AGED,
        )
        .unwrap();
    assert!(
        !sibling
            .audit_events(OTHER_ORG, 0, 100)
            .unwrap()
            .contains(&outside)
    );
    drop(sibling);

    drop(api);
    let api = Service::start(management(restart(), time.clone())).await;
    let get = |path: String| {
        let api = &api;
        let local = &local;
        async move {
            api.json(local, Method::GET, &path, Some(ADMIN), None, StatusCode::OK)
                .await
        }
    };
    assert_eq!(get(a.clone()).await, placed);
    assert_eq!(get(format!("{holds}?limit=1")).await, json!([placed]));
    assert_eq!(
        get(format!("{holds}?after=case-a")).await,
        json!([open_ended])
    );
    let export = || {
        let api = &api;
        let local = &local;
        async move {
            serde_json::from_value::<Vec<AuditEvent>>(
                api.json(
                    local,
                    Method::GET,
                    &format!("{ORG_PATH}/audit"),
                    Some(READER),
                    None,
                    StatusCode::OK,
                )
                .await,
            )
            .unwrap()
        }
    };
    let items = export().await;
    assert!(items.contains(&first) && items.contains(&second) && items.contains(&future));
    assert!(!items.iter().any(|event| event.kind == "license_installed"));
    assert_eq!(
        items
            .iter()
            .filter(|event| event.kind == "audit_hold_placed")
            .count(),
        2
    );
    assert_eq!(restart().prune_audit(ORG, AGED).unwrap(), 0);

    time.store(AGED + 11, SeqCst); // Compliance actions remain available after license expiry.
    api.json(
        &local,
        Method::DELETE,
        &a,
        Some(READER),
        None,
        StatusCode::FORBIDDEN,
    )
    .await;
    let released = api
        .json(
            &local,
            Method::DELETE,
            &a,
            Some(ADMIN),
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(released["released_at"], AGED + 11);
    assert_eq!(
        api.json(
            &local,
            Method::DELETE,
            &a,
            Some(ADMIN),
            None,
            StatusCode::OK
        )
        .await,
        released
    );
    api.json(
        &local,
        Method::PUT,
        &a,
        Some(ADMIN),
        Some(a_range),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(restart().prune_audit(ORG, AGED + 11).unwrap(), 1);
    let items = export().await;
    assert!(!items.contains(&first));
    assert!(items.contains(&second) && items.contains(&future));
    assert_eq!(
        items
            .iter()
            .filter(|event| event.kind == "audit_hold_released")
            .count(),
        1
    );

    api.json(
        &local,
        Method::DELETE,
        &b,
        Some(ADMIN),
        None,
        StatusCode::OK,
    )
    .await;
    api.json(
        &local,
        Method::DELETE,
        &format!("{holds}/missing"),
        Some(ADMIN),
        None,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(restart().prune_audit(ORG, AGED + 11).unwrap(), 4);
    let items = export().await;
    assert!(!items.contains(&second) && !items.contains(&future));
    assert_eq!(
        items
            .iter()
            .filter(|event| event.kind == "audit_hold_released")
            .count(),
        2
    );
    assert!(get(b).await["released_at"].is_number());

    let c = format!("{holds}/case-c");
    let d = format!("{holds}/case-d");
    let range = json!({"first_sequence":1});
    let third = api
        .json(
            &local,
            Method::PUT,
            &c,
            Some(ADMIN),
            Some(range.clone()),
            StatusCode::OK,
        )
        .await;
    restart()
        .configure_audit_outbox(ORG, 1, &["required".into()])
        .unwrap();
    api.json(
        &local,
        Method::DELETE,
        &c,
        Some(ADMIN),
        None,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(get(c).await, third);
    api.json(
        &local,
        Method::PUT,
        &d,
        Some(ADMIN),
        Some(range),
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    api.json(
        &local,
        Method::GET,
        &d,
        Some(ADMIN),
        None,
        StatusCode::NOT_FOUND,
    )
    .await;
}
