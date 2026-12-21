#![cfg(all(unix, feature = "sso"))]

use anyhow::{Context, Result, ensure};
use axum::{Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::post};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    fleet::{MachineProof, PolicyBundle, RefreshLock},
    http::utc_seconds,
    license::LicenseTerms,
    policy::PolicyLease,
    signed_envelope, signing_message,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Write as _,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::mpsc::{self, UnboundedReceiver, UnboundedSender},
    task::JoinHandle,
    time::{sleep, timeout},
};

const ORG: &str = "refresh-fixture";
const MACHINE: &str = "machine-fixture";
const KEY_ID: &str = "refresh-signing-fixture";
const INTERVAL: u64 = 120;
const DEADLINE: Duration = Duration::from_secs(10);
const PRIVATE_ERROR: &str = "fixture-private-management-diagnostic";
const SERVE: u8 = 0;
const FAIL: u8 = 1;
const HOLD: u8 = 2;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn envelope(domain: Domain, signer: &SigningKey, terms: &impl Serialize) -> Result<String> {
    let payload = serde_json::to_vec(terms)?;
    let signature = signer.sign(&signing_message(domain, KEY_ID, &payload)?);
    Ok(signed_envelope(KEY_ID, &payload, &signature.to_bytes())?)
}

struct Manager {
    origin: String,
    mode: Arc<AtomicU8>,
    requests: UnboundedReceiver<MachineProof>,
    task: JoinHandle<()>,
}

#[derive(Clone)]
struct Endpoint {
    mode: Arc<AtomicU8>,
    observed: UnboundedSender<MachineProof>,
    bundle: Arc<PolicyBundle>,
}

async fn fetch(
    State(state): State<Endpoint>,
    Json(proof): Json<MachineProof>,
) -> impl IntoResponse {
    let result = match state.mode.load(SeqCst) {
        SERVE => (
            StatusCode::OK,
            serde_json::to_string(&*state.bundle).unwrap(),
        ),
        FAIL => (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("{PRIVATE_ERROR}: {}", proof.signature),
        ),
        HOLD => (StatusCode::OK, String::new()),
        _ => unreachable!(),
    };
    let _ = state.observed.send(proof);
    if result.1.is_empty() {
        std::future::pending::<()>().await;
    }
    result
}

impl Manager {
    async fn start(bundle: PolicyBundle) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let mode = Arc::new(AtomicU8::new(SERVE));
        let (observed, requests) = mpsc::unbounded_channel();
        let app = Router::new()
            .route(
                &format!("/v1/organizations/{ORG}/machines/{MACHINE}/policy/fetch"),
                post(fetch),
            )
            .with_state(Endpoint {
                mode: mode.clone(),
                observed,
                bundle: Arc::new(bundle),
            });
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok(Self {
            origin,
            mode,
            requests,
            task,
        })
    }

    async fn proof(&mut self) -> Result<MachineProof> {
        let proof = timeout(DEADLINE, self.requests.recv())
            .await
            .context("CLI did not fetch immediately")?
            .context("fixture manager stopped")?;
        ensure!(
            proof.nonce.len() == 43 && proof.signature.len() == 86,
            "invalid proof shape"
        );
        Ok(proof)
    }

    fn no_requests(&mut self) -> Result<()> {
        ensure!(
            matches!(
                self.requests.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ),
            "unexpected policy fetch"
        );
        Ok(())
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Process {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Process {
    fn spawn(mut command: Command, root: &Path, label: &str) -> Result<Self> {
        let stdout = root.join(format!("{label}.stdout"));
        let stderr = root.join(format!("{label}.stderr"));
        let file = |path: &Path| {
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(path)
        };
        let child = command
            .stdin(Stdio::null())
            .stdout(file(&stdout)?)
            .stderr(file(&stderr)?)
            .spawn()?;
        Ok(Self {
            child,
            stdout,
            stderr,
        })
    }

    async fn wait(&mut self) -> Result<ExitStatus> {
        timeout(DEADLINE, async {
            loop {
                if let Some(status) = self.child.try_wait()? {
                    return Ok(status);
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .context("refresh CLI did not exit")?
    }

    async fn terminate(&mut self) -> Result<()> {
        ensure!(
            self.child.try_wait()?.is_none(),
            "refresh CLI exited before SIGTERM"
        );
        let status = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(status.success(), "fixture failed to signal refresh CLI");
        ensure!(
            self.wait().await?.success(),
            "refresh CLI did not exit cleanly on SIGTERM"
        );
        Ok(())
    }

    async fn event(&mut self, output: &Path, count: usize) -> Result<Value> {
        timeout(DEADLINE, async {
            loop {
                let contents = fs::read_to_string(output)?;
                if let Some(line) = contents.split_terminator('\n').nth(count - 1)
                    && let Ok(event) = serde_json::from_str(line)
                {
                    return Ok(event);
                }
                ensure!(
                    self.child.try_wait()?.is_none(),
                    "refresh CLI exited before reporting"
                );
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .context("refresh CLI did not report its next attempt")?
    }

    fn clean_output(&self, secrets: &[&str], proofs: &[MachineProof]) -> Result<()> {
        for path in [&self.stdout, &self.stderr] {
            let contents = fs::read_to_string(path)?;
            ensure!(
                !secrets.iter().any(|secret| contents.contains(secret))
                    && !proofs.iter().any(|proof| {
                        contents.contains(&proof.nonce) || contents.contains(&proof.signature)
                    }),
                "refresh CLI exposed private fixture data"
            );
        }
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn supervised_refresh_cli_staggers_retries_and_releases_its_lock() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let database = root.join("host.sqlite");
    let key_file = root.join("machine.key");
    let trust = root.join("trust.json");
    let machine_seed = hex(&[67; 32]);
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&key_file)?
        .write_all(machine_seed.as_bytes())?;
    let signing = SigningKey::from_bytes(&[68; 32]);
    let public = hex(&signing.verifying_key().to_bytes());
    fs::write(
        &trust,
        json!({"license_keys":{(KEY_ID):&public},"policy_keys":{(KEY_ID):&public}}).to_string(),
    )?;
    let now = utc_seconds();
    let license = LicenseTerms {
        schema: 1,
        license_id: "refresh-license".into(),
        organization_id: ORG.into(),
        revision: 1,
        not_before: now - 60,
        expires_at: now + 1200,
        max_machines: 1,
        machine_ids: BTreeSet::from([MACHINE.into()]),
        revoked: false,
    };
    let lease = PolicyLease {
        schema: 1,
        organization_id: ORG.into(),
        machine_id: MACHINE.into(),
        license_id: license.license_id.clone(),
        license_revision: 1,
        revision: 1,
        issued_at: now - 30,
        expires_at: now + 600,
        rules: vec![],
        restrictions: vec![],
    };
    let license = envelope(Domain::License, &signing, &license)?;
    let lease = envelope(Domain::PolicyLease, &signing, &lease)?;
    let secrets = [
        machine_seed.as_str(),
        public.as_str(),
        PRIVATE_ERROR,
        &license,
        &lease,
    ];
    let mut manager = Manager::start(PolicyBundle {
        signed_license: license.clone(),
        signed_policy: Some(lease.clone()),
    })
    .await?;
    let origin = manager.origin.clone();
    let spawn = |args: &[&str], label: &str| -> Result<Process> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pilsner-enterprise"));
        command
            .env_clear()
            .env("HOME", root)
            .current_dir(root)
            .arg("--db")
            .arg(&database)
            .arg("--trust-file")
            .arg(&trust)
            .args([
                "refresh-policy",
                ORG,
                MACHINE,
                "--management-origin",
                &origin,
                "--key-file",
            ])
            .arg(&key_file)
            .args([
                "--interval-seconds",
                &INTERVAL.to_string(),
                "--retry-max-seconds",
                "4",
            ])
            .args(args);
        Process::spawn(command, root, label)
    };

    for (value, label) in [
        ("--stagger-percent=51", "too-large"),
        ("--stagger-percent=-1", "negative"),
    ] {
        let mut child = spawn(&[value], label)?;
        ensure!(
            !child.wait().await?.success(),
            "out-of-range stagger was accepted"
        );
        let stderr = fs::read_to_string(&child.stderr)?;
        ensure!(
            stderr.contains("stagger-percent"),
            "wrong invalid-flag diagnostic"
        );
        child.clean_output(&secrets, &[])?;
        manager.no_requests()?;
    }

    for (flag, label, min_delay) in [
        (Some("--stagger-percent=0"), "no-stagger", INTERVAL),
        (None, "default-stagger", INTERVAL - INTERVAL * 20 / 100),
        (Some("--stagger-percent=50"), "max-stagger", INTERVAL / 2),
    ] {
        let mut child = spawn(&flag.into_iter().collect::<Vec<_>>(), label)?;
        // A scheduled first fetch would be at least 60 seconds away.
        let proof = manager.proof().await?;
        let event = child.event(&child.stdout.clone(), 1).await?;
        ensure!(
            event["status"] == "reconciled" && event["result"]["policy_revision"] == 1,
            "the first policy fetch did not install the lease"
        );
        ensure!(
            event["next_attempt_seconds"]
                .as_u64()
                .is_some_and(|delay| (min_delay..=INTERVAL).contains(&delay)),
            "refresh delay fell outside its configured range"
        );
        ensure!(
            RefreshLock::acquire(&database).is_err(),
            "running CLI did not hold its lock"
        );
        child.terminate().await?;
        child.clean_output(&secrets, &[proof])?;
        ensure!(
            RefreshLock::acquire(&database).is_ok(),
            "SIGTERM did not release the refresh lock"
        );
        manager.no_requests()?;
    }

    manager.mode.store(FAIL, SeqCst);
    let mut child = spawn(&["--stagger-percent=0"], "failed-fetches")?;
    let mut proofs = Vec::new();
    for (index, delay) in [1, 2, 4].into_iter().enumerate() {
        proofs.push(manager.proof().await?);
        let event = child.event(&child.stderr.clone(), index + 1).await?;
        ensure!(
            event["status"] == "refresh_failed" && event["next_attempt_seconds"] == delay,
            "failure retries did not double up to the configured maximum"
        );
    }
    child.terminate().await?;
    child.clean_output(&secrets, &proofs)?;
    manager.no_requests()?;

    manager.mode.store(HOLD, SeqCst);
    let mut child = spawn(&["--stagger-percent=50"], "interrupted-fetch")?;
    let proof = manager.proof().await?;
    child.terminate().await?;
    child.clean_output(&secrets, &[proof])?;
    ensure!(
        fs::metadata(&child.stdout)?.len() == 0 && fs::metadata(&child.stderr)?.len() == 0,
        "cancelled fetch emitted a refresh result"
    );
    ensure!(
        RefreshLock::acquire(&database).is_ok(),
        "cancelled fetch retained the refresh lock"
    );
    manager.no_requests()?;
    Ok(())
}
