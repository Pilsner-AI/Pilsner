use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    enrollment::{EnrollmentProof, MachineIdentity, enrollment_message},
    fleet::{self, MachineProof, PolicyBundle},
    gate::{Action, ManagedRequest},
    http::{Management, Role, ScopedCredential},
    license::{LicenseTerms, LicenseVerifier},
    policy::{Decision, Effect, PolicyLease, PolicyVerifier, Rule},
    signed_envelope, signing_message,
    store::{Store, StoreError},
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
const ROTATED_AT: i64 = NOW + 1;
const RECONNECTED_AT: i64 = LICENSE_END + 1;
const ROTATED_LEASE_END: i64 = NOW + 720;
const ROTATED_LICENSE_END: i64 = NOW + 900;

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
            &base16ct::lower::encode_string(&Sha256::digest(ADMIN)),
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

    fn signed_policy(id: usize, revision: u64, keys: &Keys) -> String {
        let (issued_at, expires_at, effect) = if revision == 1 {
            (NOW, LEASE_END, Effect::Allow)
        } else {
            (ROTATED_AT, ROTATED_LEASE_END, Effect::Deny)
        };
        let lease = PolicyLease {
            schema: 1,
            organization_id: ORG.into(),
            machine_id: machine(id),
            license_id: "fixture-license".into(),
            license_revision: revision,
            revision,
            issued_at,
            expires_at,
            rules: vec![Rule {
                subject: "fixture-user".into(),
                action: "workspace_create".into(),
                resource: "repo/fixture/workspace".into(),
                effect,
            }],
            restrictions: vec![],
        };
        envelope(Domain::PolicyLease, &keys.policy, &lease)
    }

    async fn install_policy(&self, id: usize, revision: u64, keys: &Keys) {
        self.send(
            &format!("{ROOT}/machines/{}/policy", machine(id)),
            Method::PUT,
            json!({"signed": Self::signed_policy(id, revision, keys)}),
            true,
            StatusCode::OK,
        )
        .await;
    }

    async fn rollout(&self, ids: &[usize], keys: &Keys, preview: bool, changed: bool) {
        assert!((1..=100).contains(&ids.len()));
        let route = if preview {
            "/policy-rollouts/preview"
        } else {
            "/policy-rollouts"
        };
        let policies = ids
            .iter()
            .rev()
            .map(|&id| {
                json!({
                    "machine_id":machine(id), "signed":Self::signed_policy(id, 2, keys),
                })
            })
            .collect::<Vec<_>>();
        let result = self
            .send(
                &format!("{ROOT}{route}"),
                Method::POST,
                json!({"license_revision":2,"policies":policies}),
                true,
                StatusCode::OK,
            )
            .await;
        let mut expected = ids.iter().map(|&id| machine(id)).collect::<Vec<_>>();
        expected.sort_unstable();
        assert_eq!(
            result,
            json!({"organization_id":ORG,"license_revision":2,"preview":preview,
                "machines":expected.into_iter().map(|id| json!({
                    "machine_id":id,"revision":2,"changed":changed,
                })).collect::<Vec<_>>(),
            })
        );
    }

    async fn assert_inventory(&self, license: &LicenseTerms, counts: [usize; 4]) {
        const STATES: [&str; 4] = ["unenrolled", "unavailable", "pending", "served"];
        let mut observed = [0; 4];
        let mut seen = Vec::new();
        let mut after: Option<String> = None;
        let assigned = license.machine_ids.len();
        let limit = if assigned <= 8 { 3 } else { 100 };
        for _ in 0..assigned.div_ceil(limit) {
            let mut path = format!("{ROOT}/machines?limit={limit}");
            if let Some(cursor) = &after {
                path.push_str(&format!("&after={cursor}"));
            }
            let page = self
                .send(&path, Method::GET, Value::Null, true, StatusCode::OK)
                .await;
            assert_eq!(page["organization_id"], ORG);
            assert_eq!(page["assigned"], assigned);
            assert_eq!(page["enrolled"], assigned - counts[0]);
            assert_eq!(page["max_machines"], license.max_machines);
            assert_eq!(page["license_revision"], license.revision);
            assert_eq!(page["expires_at"], license.expires_at);
            let rows = page["machines"].as_array().unwrap();
            assert_eq!(rows.len(), (assigned - seen.len()).min(limit));
            for row in rows {
                assert_eq!(row.as_object().unwrap().len(), 8);
                let id = row["machine_id"].as_str().unwrap();
                let state = row["state"].as_str().unwrap();
                observed[STATES.iter().position(|&value| value == state).unwrap()] += 1;
                assert_eq!(row["enrolled_at"].is_null(), state == "unenrolled", "{id}");
                if matches!(state, "unenrolled" | "unavailable") {
                    assert_eq!(row["policy_revision"], Value::Null, "{id}");
                    assert_eq!(row["policy_expires_at"], Value::Null, "{id}");
                } else {
                    assert_eq!(row["policy_revision"], license.revision, "{id}");
                    assert_eq!(
                        row["policy_expires_at"],
                        if license.revision == 1 {
                            LEASE_END
                        } else {
                            ROTATED_LEASE_END
                        },
                        "{id}"
                    );
                }
                if state == "served" {
                    assert_eq!(
                        row["last_fetched_license_revision"], license.revision,
                        "{id}"
                    );
                    assert_eq!(
                        row["last_fetched_policy_revision"], license.revision,
                        "{id}"
                    );
                    assert!(row["last_fetch_at"].is_i64(), "{id}");
                } else if state == "pending" {
                    assert_ne!(
                        row["last_fetched_policy_revision"], license.revision,
                        "{id}"
                    );
                }
                seen.push(id.to_owned());
            }
            if seen.len() < assigned {
                assert_eq!(page["next_after"].as_str(), seen.last().map(String::as_str));
                after = Some(page["next_after"].as_str().unwrap().to_owned());
            } else {
                assert_eq!(page["next_after"], Value::Null);
                break;
            }
        }
        assert_eq!(
            seen.iter().collect::<Vec<_>>(),
            license.machine_ids.iter().collect::<Vec<_>>()
        );
        assert_eq!(observed, counts, "{STATES:?}");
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

    async fn bundle(&self, id: usize, now: i64) -> PolicyBundle {
        serde_json::from_value(self.fetch(id, id, now, StatusCode::OK).await).unwrap()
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

async fn workload_count<T: Send + 'static, F, Fut>(phase: &str, count: usize, each: F) -> Vec<T>
where
    F: Fn(usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = T> + Send + 'static,
{
    let start = Instant::now();
    let each = Arc::new(each);
    let mut tasks = JoinSet::new();
    for lane in 0..CONCURRENCY.min(count) {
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

fn host_decision(host: &Store, machine: &str, now: i64) -> Decision {
    let request = ManagedRequest {
        subject: "fixture-user",
        groups: &BTreeSet::new(),
        repository: None,
        action: Action::WorkspaceCreate,
        resource: "repo/fixture/workspace",
    };
    host.evaluate_managed(ORG, machine, &request, now).unwrap()
}

fn assert_boundaries(
    host: &Store,
    machine: &str,
    lease_end: i64,
    license_end: i64,
    active: Decision,
) {
    for (time, expected) in [
        (lease_end - 1, active),
        (lease_end, Decision::LeaseUnavailable),
        (license_end - 1, Decision::LeaseUnavailable),
        (license_end, Decision::Community),
    ] {
        assert_eq!(
            host_decision(host, machine, time),
            expected,
            "{machine} at {time}"
        );
    }
}

fn host_path(dir: &Path, id: usize) -> PathBuf {
    dir.join(format!("machine-{id}.sqlite"))
}

fn host_policy(path: PathBuf, keys: &Keys, id: usize, bundle: &PolicyBundle) {
    let machine = machine(id);
    let host = keys.open(&path);
    let installed = host
        .reconcile_machine_policy(ORG, &machine, bundle, NOW)
        .unwrap();
    assert_eq!(installed.license.revision, Some(1));
    assert_eq!(installed.policy_revision, Some(1));
    assert_eq!(installed.policy_expires_at, Some(LEASE_END));
    drop(host);
    assert_boundaries(
        &keys.open(&path),
        &machine,
        LEASE_END,
        LICENSE_END,
        Decision::Allow,
    );
}

async fn refresh_cohort(
    phase: &str,
    api: &Arc<ManagementFixture>,
    ids: Vec<usize>,
    now: i64,
    host_dir: &Arc<PathBuf>,
    keys: &Arc<Keys>,
) {
    let (api, host_dir, keys) = (api.clone(), host_dir.clone(), keys.clone());
    workload_count(phase, ids.len(), move |index| {
        let id = ids[index];
        let api = api.clone();
        let keys = keys.clone();
        let file = host_path(&host_dir, id);
        async move {
            let bundle = api.bundle(id, now).await;
            tokio::task::spawn_blocking(move || {
                let name = machine(id);
                let host = keys.open(&file);
                let status = host
                    .reconcile_machine_policy(ORG, &name, &bundle, now)
                    .unwrap();
                assert_eq!(status.license.revision, Some(2), "{name}");
                assert_eq!(status.policy_revision, Some(2), "{name}");
                assert_eq!(status.policy_expires_at, Some(ROTATED_LEASE_END), "{name}");
                drop(host);
                let reopened = keys.open(&file);
                assert_eq!(
                    host_decision(&reopened, &name, now),
                    Decision::Deny,
                    "{name}"
                );
                assert_boundaries(
                    &reopened,
                    &name,
                    ROTATED_LEASE_END,
                    ROTATED_LICENSE_END,
                    Decision::Deny,
                );
            })
            .await
            .unwrap();
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "opt-in: creates 1,001 temporary host stores and exercises fleet redistribution"]
async fn fleet_1000_distinct_enrolled_machines() {
    assert_fleet_recovery(MACHINES).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fleet_recovers_after_retirement_and_redistribution() {
    assert_fleet_recovery(8).await;
}

async fn assert_fleet_recovery(count: usize) {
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
        (0..=count)
            .map(|id| machine_key(id).verifying_key().to_bytes())
            .collect::<BTreeSet<_>>()
            .len(),
        count + 1
    );
    let central = Arc::new(ManagementFixture::start(keys.open(&db), NOW).await);
    let mut license = LicenseTerms {
        schema: 1,
        license_id: "fixture-license".into(),
        organization_id: ORG.into(),
        revision: 1,
        not_before: NOW,
        expires_at: LICENSE_END,
        max_machines: count as u32,
        machine_ids: (0..count).map(machine).collect(),
        revoked: false,
    };
    let old_license = envelope(Domain::License, &keys.license, &license);
    central
        .send(
            &format!("{ROOT}/license"),
            Method::PUT,
            json!({"signed": old_license}),
            true,
            StatusCode::OK,
        )
        .await;
    central.assert_inventory(&license, [count, 0, 0, 0]).await;
    let api = central.clone();
    workload_count("mint and enroll", count, move |id| {
        let api = api.clone();
        async move {
            api.enroll(id).await;
        }
    })
    .await;
    let api = central.clone();
    let signer = keys.clone();
    workload_count("install signed policies", count, move |id| {
        let api = api.clone();
        let signer = signer.clone();
        async move {
            api.install_policy(id, 1, &signer).await;
        }
    })
    .await;
    central.assert_inventory(&license, [0, 0, count, 0]).await;
    let api = central.clone();
    let bundles = workload_count("authenticated machine fetch", count, move |id| {
        let api = api.clone();
        async move { api.bundle(id, NOW).await }
    })
    .await;
    central.assert_inventory(&license, [0, 0, 0, count]).await;
    central.fetch(0, 1, NOW, StatusCode::UNAUTHORIZED).await;
    let outside = format!("{ROOT}/machines/{}/enrollment", machine(count));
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
    too_many.machine_ids.insert(machine(count));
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
    let (local_signers, local_dir, original) = (keys.clone(), host_dir.clone(), bundles.clone());
    workload_count(
        "offline install, restart, and expiry checks",
        count,
        move |id| {
            let bundles = original.clone();
            let keys = local_signers.clone();
            let file = host_path(&local_dir, id);
            async move {
                tokio::task::spawn_blocking(move || host_policy(file, &keys, id, &bundles[id]))
                    .await
                    .unwrap();
            }
        },
    )
    .await;

    let recovery = Instant::now();
    let central = Arc::new(ManagementFixture::start(keys.open(&db), ROTATED_AT).await);
    assert_eq!(
        central.bundle(1, ROTATED_AT).await.signed_policy,
        bundles[1].signed_policy
    );
    license.revision = 2;
    license.expires_at = ROTATED_LICENSE_END;
    assert!(license.machine_ids.remove(&machine(0)));
    assert!(license.machine_ids.insert(machine(count)));
    central
        .send(
            &format!("{ROOT}/license"),
            Method::PUT,
            json!({"signed":envelope(Domain::License, &keys.license, &license)}),
            true,
            StatusCode::OK,
        )
        .await;
    central
        .assert_inventory(&license, [1, count - 1, 0, 0])
        .await;
    central
        .fetch(0, 0, ROTATED_AT, StatusCode::UNAUTHORIZED)
        .await;
    central
        .send(
            &format!("{ROOT}/license"),
            Method::PUT,
            json!({"signed":old_license}),
            true,
            StatusCode::CONFLICT,
        )
        .await;
    central.enroll(count).await;
    central
        .send(
            &outside,
            Method::POST,
            json!({"seconds":300}),
            true,
            StatusCode::CONFLICT,
        )
        .await;
    central
        .fetch(count, 0, ROTATED_AT, StatusCode::UNAUTHORIZED)
        .await;

    let delayed = vec![1, count / 2, count - 1];
    let immediate: Vec<_> = (1..count).filter(|id| !delayed.contains(id)).collect();
    let (api, local_dir, local_keys, ids) = (
        central.clone(),
        host_dir.clone(),
        keys.clone(),
        immediate.clone(),
    );
    workload_count(
        "license-only refresh, immediate survivors",
        ids.len(),
        move |i| {
            let id = ids[i];
            let (api, keys, file) = (api.clone(), local_keys.clone(), host_path(&local_dir, id));
            async move {
                let bundle = api.bundle(id, ROTATED_AT).await;
                assert!(
                    bundle.signed_policy.is_none(),
                    "{} received its stale lease",
                    machine(id)
                );
                tokio::task::spawn_blocking(move || {
                    let name = machine(id);
                    let host = keys.open(&file);
                    let installed = host
                        .reconcile_machine_policy(ORG, &name, &bundle, ROTATED_AT)
                        .unwrap();
                    assert_eq!(installed.license.revision, Some(2), "{name}");
                    assert_eq!(installed.policy_revision, None, "{name}");
                    assert_eq!(
                        host_decision(&host, &name, ROTATED_AT),
                        Decision::LeaseUnavailable,
                        "{name}"
                    );
                })
                .await
                .unwrap();
            }
        },
    )
    .await;

    let probe = immediate[0];
    let rollout = Instant::now();
    central.rollout(&[probe], &keys, true, true).await;
    assert!(
        central
            .bundle(probe, ROTATED_AT)
            .await
            .signed_policy
            .is_none()
    );
    let canary = keys.open(&host_path(&host_dir, probe));
    assert_eq!(
        host_decision(&canary, &machine(probe), ROTATED_AT),
        Decision::LeaseUnavailable
    );
    drop(canary);
    central.assert_inventory(&license, [0, count, 0, 0]).await;
    central.rollout(&[probe], &keys, false, true).await;
    central.rollout(&[probe], &keys, false, false).await;
    central
        .assert_inventory(&license, [0, count - 1, 1, 0])
        .await;
    refresh_cohort(
        "refresh canary",
        &central,
        vec![probe],
        ROTATED_AT,
        &host_dir,
        &keys,
    )
    .await;

    let remaining: Vec<_> = (1..=count).filter(|&id| id != probe).collect();
    for group in remaining.chunks(100) {
        central.rollout(group, &keys, false, true).await;
    }
    central
        .assert_inventory(&license, [0, 0, count - 1, 1])
        .await;
    eprintln!(
        "distribute revision 2 policies: {:.2}s for {count} machines",
        rollout.elapsed().as_secs_f64()
    );

    let mut ready: Vec<_> = immediate.into_iter().filter(|&id| id != probe).collect();
    ready.push(count);
    refresh_cohort(
        "refresh immediate survivors and replacement",
        &central,
        ready,
        ROTATED_AT,
        &host_dir,
        &keys,
    )
    .await;
    central
        .assert_inventory(&license, [0, 0, delayed.len(), count - delayed.len()])
        .await;

    let revised = central.bundle(probe, ROTATED_AT).await;
    let name = machine(probe);
    let refreshed = keys.open(&host_path(&host_dir, probe));
    assert!(matches!(
        refreshed.reconcile_machine_policy(ORG, &name, &bundles[probe], ROTATED_AT),
        Err(StoreError::RevisionConflict)
    ));
    let stale_policy = PolicyBundle {
        signed_license: revised.signed_license,
        signed_policy: bundles[probe].signed_policy.clone(),
    };
    assert!(matches!(
        refreshed.reconcile_machine_policy(ORG, &name, &stale_policy, ROTATED_AT),
        Err(StoreError::LeaseOutOfBounds)
    ));
    assert_eq!(
        refreshed
            .license_status(ORG, &name, ROTATED_AT)
            .unwrap()
            .revision,
        Some(2)
    );
    assert_eq!(host_decision(&refreshed, &name, ROTATED_AT), Decision::Deny);

    // These hosts never received revision 2 before the listener went down.
    let mut central = Arc::try_unwrap(central).ok().unwrap();
    central.stop().await;
    for &id in &delayed {
        let name = machine(id);
        assert!(
            fleet::fetch(&central.url, ORG, &name, &machine_key(id), RECONNECTED_AT)
                .await
                .is_err()
        );
        let host = keys.open(&host_path(&host_dir, id));
        assert_eq!(
            host.license_status(ORG, &name, ROTATED_AT)
                .unwrap()
                .revision,
            Some(1)
        );
        assert_boundaries(&host, &name, LEASE_END, LICENSE_END, Decision::Allow);
    }
    drop(central);
    let central = Arc::new(ManagementFixture::start(keys.open(&db), RECONNECTED_AT).await);
    central
        .assert_inventory(&license, [0, 0, delayed.len(), count - delayed.len()])
        .await;
    refresh_cohort(
        "reconnect delayed survivors",
        &central,
        delayed,
        RECONNECTED_AT,
        &host_dir,
        &keys,
    )
    .await;
    central
        .fetch(0, 0, RECONNECTED_AT, StatusCode::UNAUTHORIZED)
        .await;
    central.assert_inventory(&license, [0, 0, 0, count]).await;

    let db = rusqlite::Connection::open(&db).unwrap();
    let enrolled = db
        .prepare("SELECT machine_id FROM machines WHERE organization_id = ?1 ORDER BY machine_id")
        .unwrap()
        .query_map([ORG], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        enrolled,
        license.machine_ids.into_iter().collect::<Vec<_>>()
    );
    assert_eq!(enrolled.len(), count);
    eprintln!(
        "restart and fleet recovery: {:.2}s; total wall: {:.2}s",
        recovery.elapsed().as_secs_f64(),
        begun.elapsed().as_secs_f64()
    );
}
