use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    enrollment::{EnrollmentProof, MachineIdentity, enrollment_message},
    fleet::{MachineProof, PolicyBundle},
    gate::{Action, ManagedRequest},
    http::{Management, Role, ScopedCredential},
    license::{LicenseTerms, LicenseVerifier},
    policy::{Decision, Effect, PolicyLease, PolicyVerifier, Rule},
    signed_envelope, signing_message,
    store::Store,
};
use reqwest::{Client, Method, StatusCode};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    task::{JoinHandle, JoinSet},
};

const MACHINES: usize = 1000;
const CONCURRENCY: usize = 16;
const ORG: &str = "synthetic-fleet";
const ROOT: &str = "/v1/organizations/synthetic-fleet";
const ADMIN: &str = "synthetic-fleet-qualification-admin";
const NOW: i64 = 2_000_000_000;
const LEASE_END: i64 = NOW + 120;
const LICENSE_END: i64 = NOW + 600;

struct Keys {
    license: SigningKey,
    policy: SigningKey,
}

impl Keys {
    fn open(&self, path: &Path) -> Store {
        let keys = |signer: &SigningKey| {
            BTreeMap::from([("fixture".into(), signer.verifying_key().to_bytes())])
        };
        Store::open(
            path,
            LicenseVerifier::new(keys(&self.license)).unwrap(),
            PolicyVerifier::new(keys(&self.policy), None).unwrap(),
        )
        .unwrap()
    }
}

struct ManagementFixture {
    url: String,
    client: Client,
    task: JoinHandle<()>,
}

impl ManagementFixture {
    async fn start(store: Store, now: i64) -> Self {
        let auth = ScopedCredential::new(
            ORG.into(),
            Role::Administrator,
            &format!("{:x}", Sha256::digest(ADMIN)),
        )
        .unwrap();
        let app = Management::with_clock(Arc::new(store), vec![auth], move || now)
            .unwrap()
            .router();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        Self { url, client, task }
    }

    async fn send(
        &self,
        path: &str,
        method: Method,
        body: Value,
        admin: bool,
        code: StatusCode,
    ) -> Value {
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.url))
            .json(&body);
        if admin {
            req = req.bearer_auth(ADMIN);
        }
        let res = req.send().await.unwrap();
        assert_eq!(res.status(), code, "{path}");
        res.json().await.unwrap()
    }

    async fn enroll(&self, id: usize) {
        let machine = machine(id);
        let route = format!("{ROOT}/machines/{machine}/enrollment");
        let challenge = self
            .send(
                &route,
                Method::POST,
                json!({"seconds":300}),
                true,
                StatusCode::OK,
            )
            .await;
        let token = challenge["token"].as_str().unwrap().to_owned();
        let key = machine_key(id);
        let public = key.verifying_key().to_bytes();
        let proof = EnrollmentProof {
            public_key: public.iter().map(|byte| format!("{byte:02x}")).collect(),
            signature: URL_SAFE_NO_PAD.encode(
                key.sign(&enrollment_message(ORG, &machine, &token, &public).unwrap())
                    .to_bytes(),
            ),
            token,
        };
        let response = self
            .send(&route, Method::PUT, json!(proof), false, StatusCode::OK)
            .await;
        let identity: MachineIdentity = serde_json::from_value(response).unwrap();
        assert_eq!(identity.machine_id, machine);
        assert_eq!(identity.public_key, proof.public_key);
    }

    async fn install_policy(&self, id: usize, revision: u64, keys: &Keys) {
        let lease = PolicyLease {
            schema: 1,
            organization_id: ORG.into(),
            machine_id: machine(id),
            license_id: "fixture-license".into(),
            license_revision: revision,
            revision,
            issued_at: NOW,
            expires_at: LEASE_END,
            rules: vec![Rule {
                subject: "fixture-user".into(),
                action: "workspace_create".into(),
                resource: "repo/fixture/workspace".into(),
                effect: Effect::Allow,
            }],
            restrictions: vec![],
        };
        self.send(
            &format!("{ROOT}/machines/{}/policy", machine(id)),
            Method::PUT,
            json!({"signed": envelope(Domain::PolicyLease, &keys.policy, &lease)}),
            true,
            StatusCode::OK,
        )
        .await;
    }

    async fn fetch(&self, id: usize, signer: usize, now: i64, code: StatusCode) -> Value {
        let proof = MachineProof::sign(ORG, &machine(id), &machine_key(signer), now).unwrap();
        self.send(
            &format!("{ROOT}/machines/{}/policy/fetch", machine(id)),
            Method::POST,
            json!(proof),
            false,
            code,
        )
        .await
    }

    async fn stop(&mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for ManagementFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn machine(id: usize) -> String {
    format!("fixture-machine-{id:04}")
}

fn machine_key(id: usize) -> SigningKey {
    let mut hasher = Sha256::new();
    hasher.update(b"pilsner/synthetic-fleet-qualification/");
    hasher.update((id as u64).to_be_bytes());
    SigningKey::from_bytes(&hasher.finalize().into())
}

fn envelope(domain: Domain, key: &SigningKey, terms: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(terms).unwrap();
    let signature = key.sign(&signing_message(domain, "fixture", &bytes).unwrap());
    signed_envelope("fixture", &bytes, &signature.to_bytes()).unwrap()
}

async fn workload<T: Send + 'static, F, Fut>(phase: &str, each: F) -> Vec<T>
where
    F: Fn(usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = T> + Send + 'static,
{
    workload_count(phase, MACHINES, each).await
}

async fn workload_count<T: Send + 'static, F, Fut>(phase: &str, count: usize, each: F) -> Vec<T>
where
    F: Fn(usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = T> + Send + 'static,
{
    let start = Instant::now();
    let each = Arc::new(each);
    let mut tasks = JoinSet::new();
    for lane in 0..CONCURRENCY {
        let each = each.clone();
        tasks.spawn(async move {
            let mut results = Vec::new();
            for index in (lane..count).step_by(CONCURRENCY) {
                let began = Instant::now();
                let result = each(index).await;
                results.push((index, result, began.elapsed()));
            }
            results
        });
    }
    let mut samples = Vec::new();
    let mut results = Vec::new();
    while let Some(result) = tasks.join_next().await {
        for (index, value, elapsed) in result.unwrap() {
            results.push((index, value));
            samples.push(elapsed);
        }
    }
    let wall = start.elapsed().as_secs_f64();
    assert_eq!(results.len(), count);
    samples.sort_unstable();
    let p = |percent: usize| samples[(count * percent).div_ceil(100) - 1].as_secs_f64() * 1000.0;
    eprintln!(
        "{phase}: {wall:.2}s, {:.1} machines/s, p50 {:.1} ms, p95 {:.1} ms, p99 {:.1} ms",
        count as f64 / wall,
        p(50),
        p(95),
        p(99)
    );
    results.sort_unstable_by_key(|entry| entry.0);
    results.into_iter().map(|(_, value)| value).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in: compares signed license reads and enrollment on a 1,000-seat license"]
async fn fleet_enrollment_latency() {
    let temporary = tempfile::tempdir().unwrap();
    let keys = Keys {
        license: SigningKey::from_bytes(&[111; 32]),
        policy: SigningKey::from_bytes(&[112; 32]),
    };
    let central = Arc::new(
        ManagementFixture::start(keys.open(&temporary.path().join("management.sqlite")), NOW).await,
    );
    let license = LicenseTerms {
        schema: 1,
        license_id: "fixture-license".into(),
        organization_id: ORG.into(),
        revision: 1,
        not_before: NOW,
        expires_at: LICENSE_END,
        max_machines: MACHINES as u32,
        machine_ids: (0..MACHINES).map(machine).collect(),
        revoked: false,
    };
    central
        .send(
            &format!("{ROOT}/license"),
            Method::PUT,
            json!({"signed":envelope(Domain::License, &keys.license, &license)}),
            true,
            StatusCode::OK,
        )
        .await;
    let api = central.clone();
    workload_count("license status, 300 reads", 300, move |id| {
        let api = api.clone();
        async move {
            let path = format!("{ROOT}/machines/{}/license", machine(id));
            let result = api
                .send(&path, Method::GET, Value::Null, true, StatusCode::OK)
                .await;
            assert_eq!(result["edition"], "enterprise");
        }
    })
    .await;
    workload_count("mint and enroll, 200 machines", 200, move |id| {
        let api = central.clone();
        async move {
            api.enroll(id).await;
        }
    })
    .await;
}

fn host_policy(path: PathBuf, keys: &Keys, id: usize, bundle: &PolicyBundle) {
    let machine = machine(id);
    let host = keys.open(&path);
    let installed = host
        .reconcile_machine_policy(ORG, &machine, bundle, NOW)
        .unwrap();
    assert_eq!(installed.policy_revision, Some(1));
    assert_eq!(installed.policy_expires_at, Some(LEASE_END));
    drop(host);
    let reopened = keys.open(&path);
    let request = ManagedRequest {
        subject: "fixture-user",
        groups: &BTreeSet::new(),
        repository: None,
        action: Action::WorkspaceCreate,
        resource: "repo/fixture/workspace",
    };
    assert_eq!(
        reopened
            .evaluate_managed(ORG, &machine, &request, LEASE_END - 1)
            .unwrap(),
        Decision::Allow
    );
    assert_eq!(
        reopened
            .evaluate_managed(ORG, &machine, &request, LEASE_END)
            .unwrap(),
        Decision::LeaseUnavailable
    );
    assert_eq!(
        reopened
            .evaluate_managed(ORG, &machine, &request, LICENSE_END)
            .unwrap(),
        Decision::Community
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in: creates 1,000 temporary local stores and sends 4,000+ loopback requests"]
async fn fleet_1000_distinct_enrolled_machines() {
    let temp = tempfile::tempdir().unwrap();
    let begun = Instant::now();
    let db = temp.path().join("management.sqlite");
    let host_dir = Arc::new(temp.path().join("hosts"));
    std::fs::create_dir(&*host_dir).unwrap();
    let keys = Arc::new(Keys {
        license: SigningKey::from_bytes(&[111; 32]),
        policy: SigningKey::from_bytes(&[112; 32]),
    });
    assert_eq!(
        (0..MACHINES)
            .map(|id| machine_key(id).verifying_key().to_bytes())
            .collect::<BTreeSet<_>>()
            .len(),
        MACHINES
    );
    let central = Arc::new(ManagementFixture::start(keys.open(&db), NOW).await);
    let mut license = LicenseTerms {
        schema: 1,
        license_id: "fixture-license".into(),
        organization_id: ORG.into(),
        revision: 1,
        not_before: NOW,
        expires_at: LICENSE_END,
        max_machines: MACHINES as u32,
        machine_ids: (0..MACHINES).map(machine).collect(),
        revoked: false,
    };
    central
        .send(
            &format!("{ROOT}/license"),
            Method::PUT,
            json!({"signed":envelope(Domain::License, &keys.license, &license)}),
            true,
            StatusCode::OK,
        )
        .await;
    let api = central.clone();
    workload("mint and enroll", move |id| {
        let api = api.clone();
        async move {
            api.enroll(id).await;
        }
    })
    .await;
    let api = central.clone();
    let signer = keys.clone();
    workload("install signed policies", move |id| {
        let api = api.clone();
        let signer = signer.clone();
        async move {
            api.install_policy(id, 1, &signer).await;
        }
    })
    .await;
    let api = central.clone();
    let bundles = workload("authenticated machine fetch", move |id| {
        let api = api.clone();
        async move {
            serde_json::from_value::<PolicyBundle>(api.fetch(id, id, NOW, StatusCode::OK).await)
                .unwrap()
        }
    })
    .await;
    central.fetch(0, 1, NOW, StatusCode::UNAUTHORIZED).await;
    let outside = format!("{ROOT}/machines/{}/enrollment", machine(MACHINES));
    central
        .send(
            &outside,
            Method::POST,
            json!({"seconds":300}),
            true,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    let mut too_many = license.clone();
    too_many.revision = 2;
    too_many.machine_ids.insert(machine(MACHINES));
    central
        .send(
            &format!("{ROOT}/license"),
            Method::PUT,
            json!({"signed":envelope(Domain::License, &keys.license, &too_many)}),
            true,
            StatusCode::BAD_REQUEST,
        )
        .await;
    let mut central = Arc::try_unwrap(central).ok().unwrap();
    central.stop().await;
    drop(central);

    let bundles = Arc::new(bundles);
    let local_signers = keys.clone();
    workload("offline install, restart, and expiry checks", move |id| {
        let bundles = bundles.clone();
        let keys = local_signers.clone();
        let file = host_dir.join(format!("machine-{id}.sqlite"));
        async move {
            tokio::task::spawn_blocking(move || host_policy(file, &keys, id, &bundles[id]))
                .await
                .unwrap();
        }
    })
    .await;

    let replacement = Instant::now();
    let central = ManagementFixture::start(keys.open(&db), NOW + 1).await;
    let survivor: PolicyBundle =
        serde_json::from_value(central.fetch(1, 1, NOW + 1, StatusCode::OK).await).unwrap();
    assert!(survivor.signed_policy.is_some());
    license.revision = 2;
    assert!(license.machine_ids.remove(&machine(0)));
    assert!(license.machine_ids.insert(machine(MACHINES)));
    central
        .send(
            &format!("{ROOT}/license"),
            Method::PUT,
            json!({"signed":envelope(Domain::License, &keys.license, &license)}),
            true,
            StatusCode::OK,
        )
        .await;
    central.fetch(0, 0, NOW + 1, StatusCode::UNAUTHORIZED).await;
    let survivor: PolicyBundle =
        serde_json::from_value(central.fetch(1, 1, NOW + 1, StatusCode::OK).await).unwrap();
    assert!(survivor.signed_policy.is_none());
    central.enroll(MACHINES).await;
    central.install_policy(MACHINES, 2, &keys).await;
    let bundle: PolicyBundle = serde_json::from_value(
        central
            .fetch(MACHINES, MACHINES, NOW + 1, StatusCode::OK)
            .await,
    )
    .unwrap();
    let replaced = keys.open(&temp.path().join("replacement.sqlite"));
    assert_eq!(
        replaced
            .reconcile_machine_policy(ORG, &machine(MACHINES), &bundle, NOW + 1)
            .unwrap()
            .policy_revision,
        Some(2)
    );
    eprintln!(
        "restart and sampled retirement/replacement: {:.2}s; total wall: {:.2}s",
        replacement.elapsed().as_secs_f64(),
        begun.elapsed().as_secs_f64()
    );
}
