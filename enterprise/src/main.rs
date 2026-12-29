use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::{Parser, Subcommand};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    enrollment::{EnrollmentProof, MAX_ENROLLMENT_SECONDS, enrollment_message},
    fleet,
    http::{Management, Role, ScopedCredential, hex32, utc_seconds},
    license::LicenseVerifier,
    policy::PolicyVerifier,
    siem,
    sso::{Provider, Sso},
    store::Store,
};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, io::Write, net::SocketAddr, path::PathBuf, sync::Arc};
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(about = "Pilsner\u{2122} Enterprise: local management")]
struct Cli {
    #[arg(long, value_name = "PATH")]
    db: Option<PathBuf>,
    #[arg(long, value_name = "PATH")]
    trust_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    InstallLicense {
        organization: String,
        signed: PathBuf,
    },
    Status {
        organization: String,
        machine: String,
    },
    /// List licensed machine assignments and last policy deliveries.
    Fleet {
        organization: String,
        #[arg(long)]
        after: Option<String>,
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u16).range(1..=100))]
        limit: u16,
    },
    /// Show the saved machine group and whether it is still current.
    MachineGroup {
        organization: String,
        group: String,
    },
    /// Create or replace machine membership at an expected revision.
    SetMachineGroup {
        organization: String,
        group: String,
        update_file: PathBuf,
    },
    /// Validate a signed batch. Only publish the policies with --apply.
    RolloutPolicies {
        organization: String,
        batch_file: PathBuf,
        /// Require the batch to match this group's exact membership and revision.
        #[arg(long)]
        group: Option<String>,
        #[arg(long)]
        apply: bool,
    },
    InstallPolicy {
        organization: String,
        machine: String,
        signed: PathBuf,
    },
    /// List recent policy revision metadata, newest first.
    PolicyHistory {
        organization: String,
        machine: String,
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=i64::MAX as u64))]
        before: Option<u64>,
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u16).range(1..=100))]
        limit: u16,
    },
    /// Preview a freshly signed restoration of a previous policy. Publish only with --apply.
    RollbackPolicy {
        organization: String,
        machine: String,
        request_file: PathBuf,
        #[arg(long)]
        apply: bool,
    },
    ReconcilePolicy {
        organization: String,
        machine: String,
        #[arg(long)]
        management_origin: String,
        #[arg(long)]
        key_file: PathBuf,
    },
    RefreshPolicy {
        organization: String,
        machine: String,
        #[arg(long)]
        management_origin: String,
        #[arg(long)]
        key_file: PathBuf,
        #[arg(long, default_value_t = 300)]
        interval_seconds: u64,
        #[arg(long)]
        retry_max_seconds: Option<u64>,
        /// Spread recurring refreshes and retries up to this percentage early (0 to 50).
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u8).range(0..=50))]
        stagger_percent: u8,
    },
    Evaluate {
        organization: String,
        machine: String,
        subject: String,
        action: String,
        resource: String,
    },
    SimulatePolicy {
        organization: String,
        machine: String,
        #[arg(long)]
        example_file: PathBuf,
    },
    SimulateDraftPolicy {
        organization: String,
        machine: String,
        #[arg(long)]
        draft_file: PathBuf,
    },
    Audit {
        organization: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long, default_value_t = 100)]
        limit: u32,
        #[arg(long)]
        ndjson: bool,
    },
    DeliverAudit {
        organization: String,
        #[arg(long)]
        sink_file: PathBuf,
        #[arg(long, default_value_t = 100)]
        limit: u32,
        #[arg(long)]
        respect_backoff: bool,
    },
    AuditDeliveryStatus {
        organization: String,
        #[arg(long)]
        sink: String,
    },
    AuditPrune {
        organization: String,
    },
    AuditOutboxConfigure {
        organization: String,
        #[arg(long)]
        max_pending: u32,
        #[arg(long)]
        required_sink: Vec<String>,
    },
    AuditOutboxStatus {
        organization: String,
    },
    MintEnrollment {
        organization: String,
        machine: String,
        #[arg(long, default_value_t = MAX_ENROLLMENT_SECONDS)]
        seconds: i64,
    },
    MachineKey {
        output: PathBuf,
    },
    EnrollmentProof {
        organization: String,
        machine: String,
        #[arg(long)]
        token_file: PathBuf,
        #[arg(long)]
        key_file: PathBuf,
    },
    CompleteEnrollment {
        organization: String,
        machine: String,
        proof: PathBuf,
    },
    MachineIdentity {
        organization: String,
        machine: String,
    },
    ResetEnrollment {
        organization: String,
        machine: String,
    },
    LinkIdentity {
        organization: String,
        provider: String,
        subject: String,
        user: String,
    },
    UnlinkIdentity {
        organization: String,
        provider: String,
        user: String,
    },
    RevokeSessions {
        organization: String,
        user: String,
    },
    Serve {
        #[arg(long, default_value = "127.0.0.1:8890")]
        listen: SocketAddr,
        #[arg(long)]
        credentials_file: PathBuf,
        #[arg(long)]
        sso_file: Option<PathBuf>,
        /// Add PEM trust roots for HTTPS requests to OIDC token endpoints.
        #[arg(long, requires = "sso_file")]
        sso_ca_file: Option<PathBuf>,
        #[cfg(feature = "managed-hooks")]
        #[arg(long)]
        hook_trust_file: Option<PathBuf>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustFile {
    license_keys: BTreeMap<String, String>,
    policy_keys: BTreeMap<String, String>,
    max_lease_seconds: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialFile {
    organization_id: String,
    role: Role,
    token_sha256: String,
}

fn read(path: &PathBuf) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))
}

fn read_private(path: &PathBuf) -> Result<Zeroizing<String>> {
    let metadata = fs::metadata(path)?;
    ensure!(metadata.is_file(), "configuration must be a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o077 == 0,
            "configuration must have private permissions"
        );
    }
    Ok(Zeroizing::new(read(path)?))
}

fn policy_input<T: serde::de::DeserializeOwned>(
    file: PathBuf,
    limit: usize,
    kind: &str,
) -> Result<T> {
    use std::io::Read as _;
    ensure!(
        fs::metadata(&file)?.is_file(),
        "input must be a regular JSON file"
    );
    let mut bytes = Vec::new();
    fs::File::open(file)?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "policy {kind} input exceeds {limit} bytes"
    );
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid policy {kind} input"))
}

fn machine_key(path: &PathBuf) -> Result<SigningKey> {
    let seed = read_private(path)?;
    let bytes = Zeroizing::new(hex32(seed.trim())?);
    Ok(SigningKey::from_bytes(&bytes))
}

#[cfg(unix)]
fn refresh_shutdown() -> Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
    })
}

#[cfg(not(unix))]
fn refresh_shutdown() -> Result<impl Future<Output = ()>> {
    Ok(async {
        let _ = tokio::signal::ctrl_c().await;
    })
}

fn keys(input: BTreeMap<String, String>) -> Result<BTreeMap<String, [u8; 32]>> {
    input
        .into_iter()
        .map(|(id, key)| {
            let bytes = hex32(&key).with_context(|| format!("invalid public key {id}"))?;
            Ok((id, bytes))
        })
        .collect()
}

fn print(value: impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(&value)?);
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn create_machine_key(output: &PathBuf) -> Result<()> {
    let mut secret = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *secret).map_err(|_| anyhow::anyhow!("system entropy unavailable"))?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options
        .open(output)
        .context("could not create new machine key")?;
    let encoded = Zeroizing::new(hex(&*secret));
    output.write_all(encoded.as_bytes())?;
    output.sync_all()?;
    print(hex(&SigningKey::from_bytes(&secret)
        .verifying_key()
        .to_bytes()))
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match &cli.command {
        Command::MachineKey { output } => return create_machine_key(output),
        Command::EnrollmentProof {
            organization,
            machine,
            token_file,
            key_file,
        } => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                for path in [key_file, token_file] {
                    let metadata = fs::metadata(path)?;
                    ensure!(
                        metadata.is_file() && metadata.permissions().mode() & 0o077 == 0,
                        "enrollment key and token files must be private regular files"
                    );
                }
            }
            let seed = Zeroizing::new(read(key_file)?);
            let bytes = Zeroizing::new(hex32(seed.trim())?);
            let key = SigningKey::from_bytes(&bytes);
            let raw_token = Zeroizing::new(read(token_file)?);
            let token = raw_token.trim();
            let public = key.verifying_key().to_bytes();
            let message =
                Zeroizing::new(enrollment_message(organization, machine, token, &public)?);
            let signature = key.sign(&message).to_bytes();
            return print(EnrollmentProof {
                token: token.to_owned(),
                public_key: hex(&public),
                signature: URL_SAFE_NO_PAD.encode(signature),
            });
        }
        _ => {}
    }
    let trust: TrustFile =
        serde_json::from_str(&read(&cli.trust_file.context("--trust-file is required")?)?)
            .context("invalid trust configuration")?;
    let database = cli.db.context("--db is required")?;
    let license = LicenseVerifier::new(keys(trust.license_keys)?)?;
    let policy = PolicyVerifier::new(keys(trust.policy_keys)?, trust.max_lease_seconds)?;
    let store = if matches!(
        &cli.command,
        Command::SimulatePolicy { .. }
            | Command::SimulateDraftPolicy { .. }
            | Command::Fleet { .. }
            | Command::MachineGroup { .. }
            | Command::PolicyHistory { .. }
    ) {
        Store::open_read_only(&database, license, policy)?
    } else {
        Store::open(&database, license, policy)?
    };
    let now = utc_seconds();
    match cli.command {
        Command::InstallLicense {
            organization,
            signed,
        } => print(store.install_license(&organization, &read(&signed)?, now)?),
        Command::Status {
            organization,
            machine,
        } => print(store.license_status(&organization, &machine, now)?),
        Command::Fleet {
            organization,
            after,
            limit,
        } => print(store.fleet_inventory(
            &organization,
            after.as_deref(),
            usize::from(limit),
            now,
        )?),
        Command::MachineGroup {
            organization,
            group,
        } => print(
            store
                .machine_group(&organization, &group, now)?
                .context("machine group not found")?,
        ),
        Command::SetMachineGroup {
            organization,
            group,
            update_file,
        } => {
            let update = policy_input(update_file, 64 * 1024, "group")?;
            print(store.set_machine_group(&organization, &group, &update, utc_seconds())?)
        }
        Command::RolloutPolicies {
            organization,
            batch_file,
            group,
            apply,
        } => {
            if let Some(group) = group {
                let batch = policy_input(batch_file, fleet::MAX_ROLLOUT_BYTES, "group rollout")?;
                print(store.rollout_group_policies(
                    &organization,
                    &group,
                    &batch,
                    !apply,
                    utc_seconds(),
                )?)
            } else {
                let batch = policy_input(batch_file, fleet::MAX_ROLLOUT_BYTES, "rollout")?;
                print(store.rollout_policies(&organization, &batch, !apply, utc_seconds())?)
            }
        }
        Command::InstallPolicy {
            organization,
            machine,
            signed,
        } => print(store.install_policy(&organization, &machine, &read(&signed)?, now)?),
        Command::PolicyHistory {
            organization,
            machine,
            before,
            limit,
        } => {
            print(store.policy_history(&organization, &machine, before, usize::from(limit), now)?)
        }
        Command::RollbackPolicy {
            organization,
            machine,
            request_file,
            apply,
        } => {
            let request = policy_input(request_file, fleet::MAX_ROLLOUT_BYTES, "rollback")?;
            print(store.rollback_policy(
                &organization,
                &machine,
                &request,
                !apply,
                utc_seconds(),
            )?)
        }
        Command::ReconcilePolicy {
            organization,
            machine,
            management_origin,
            key_file,
        } => {
            let _lock = fleet::RefreshLock::acquire(&database)?;
            let key = machine_key(&key_file)?;
            print(
                fleet::reconcile(&store, &management_origin, &organization, &machine, &key).await?,
            )
        }
        Command::RefreshPolicy {
            organization,
            machine,
            management_origin,
            key_file,
            interval_seconds,
            retry_max_seconds,
            stagger_percent,
        } => {
            let schedule = fleet::RefreshSchedule::new(
                interval_seconds,
                retry_max_seconds.unwrap_or(interval_seconds.min(60)),
            )?
            .with_stagger_percent(stagger_percent)?;
            let client = fleet::MachineClient::new(
                &management_origin,
                &organization,
                &machine,
                machine_key(&key_file)?,
            )?;
            let _lock = fleet::RefreshLock::acquire(&database)?;
            schedule.run(&client, Arc::new(store), refresh_shutdown()?, |event| {
                let next = event.next_attempt.as_secs();
                match event.outcome {
                    Ok(result) => print(serde_json::json!({"status":"reconciled","result":result,"next_attempt_seconds":next})),
                    Err(error) => {
                        eprintln!("{}", serde_json::json!({"status":"refresh_failed","error":error.to_string(),"next_attempt_seconds":next}));
                        Ok(())
                    }
                }
            }).await
        }
        Command::Evaluate {
            organization,
            machine,
            subject,
            action,
            resource,
        } => print(store.evaluate(&organization, &machine, &subject, &action, &resource, now)?),
        Command::SimulatePolicy {
            organization,
            machine,
            example_file,
        } => {
            let input = policy_input(example_file, 12 * 1024, "simulation")?;
            print(store.simulate_policy(&organization, &machine, &input, now)?)
        }
        Command::SimulateDraftPolicy {
            organization,
            machine,
            draft_file,
        } => {
            let input = policy_input(draft_file, 64 * 1024, "simulation")?;
            print(store.simulate_draft_policy(&organization, &machine, &input, now)?)
        }
        Command::Audit {
            organization,
            after,
            limit,
            ndjson,
        } => {
            let events = store.audit_events(&organization, after, limit)?;
            if ndjson {
                for event in events {
                    print(event)?;
                }
                Ok(())
            } else {
                print(events)
            }
        }
        Command::DeliverAudit {
            organization,
            sink_file,
            limit,
            respect_backoff,
        } => {
            let sink: siem::Config = serde_json::from_str(&read_private(&sink_file)?)
                .map_err(|_| anyhow::anyhow!("invalid audit sink configuration"))?;
            match sink
                .deliver_scheduled(&store, &organization, limit, respect_backoff)
                .await
            {
                Ok(delivered) => print(delivered),
                Err(siem::DeliveryError::Deferred(at)) => {
                    print(serde_json::json!({"status":"deferred","retry_at":at}))
                }
                Err(error) => Err(error.into()),
            }
        }
        Command::AuditDeliveryStatus { organization, sink } => {
            print(store.audit_delivery_status(&organization, &sink)?)
        }
        Command::AuditPrune { organization } => print(store.prune_audit(&organization, now)?),
        Command::AuditOutboxConfigure {
            organization,
            max_pending,
            required_sink,
        } => print(store.configure_audit_outbox(&organization, max_pending, &required_sink)?),
        Command::AuditOutboxStatus { organization } => print(store.audit_outbox(&organization)?),
        Command::MintEnrollment {
            organization,
            machine,
            seconds,
        } => print(
            serde_json::json!({ "token": store.mint_enrollment(&organization, &machine, seconds, now)? }),
        ),
        Command::CompleteEnrollment {
            organization,
            machine,
            proof,
        } => {
            let proof: EnrollmentProof = serde_json::from_str(&read(&proof)?)?;
            print(store.complete_enrollment(&organization, &machine, &proof, now)?)
        }
        Command::MachineIdentity {
            organization,
            machine,
        } => print(store.machine_identity(&organization, &machine, now)?),
        Command::ResetEnrollment {
            organization,
            machine,
        } => print(store.reset_enrollment(&organization, &machine, now)?),
        Command::LinkIdentity {
            organization,
            provider,
            subject,
            user,
        } => {
            store.link_identity(&organization, &provider, &subject, &user, now)?;
            print(serde_json::json!({"linked":true}))
        }
        Command::RevokeSessions { organization, user } => {
            print(store.revoke_sessions(&organization, &user, now)?)
        }
        Command::UnlinkIdentity {
            organization,
            provider,
            user,
        } => {
            store.unlink_identity(&organization, &provider, &user, now)?;
            print(serde_json::json!({"linked":false}))
        }
        Command::MachineKey { .. } | Command::EnrollmentProof { .. } => unreachable!(),
        Command::Serve {
            listen,
            credentials_file,
            sso_file,
            sso_ca_file,
            #[cfg(feature = "managed-hooks")]
            hook_trust_file,
        } => {
            ensure!(
                listen.ip().is_loopback(),
                "management HTTP must bind to loopback"
            );
            let credentials: Vec<CredentialFile> = serde_json::from_str(&read(&credentials_file)?)
                .context("invalid credential configuration")?;
            let credentials = credentials
                .into_iter()
                .map(|entry| {
                    ScopedCredential::new(entry.organization_id, entry.role, &entry.token_sha256)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let store = Arc::new(store);
            let management = Management::new(store.clone(), credentials)?;
            #[cfg(feature = "managed-hooks")]
            let management = if let Some(path) = hook_trust_file {
                use pilsner_enterprise::hooks::{HookRuntime, HookTrust};
                let hook_keys =
                    serde_json::from_str(&read(&path)?).context("invalid hook trust keys")?;
                management.with_hooks(HookTrust::new(keys(hook_keys)?)?, HookRuntime::new()?)
            } else {
                management
            };
            let mut app = management.router();
            if let Some(sso_file) = sso_file {
                let providers: Vec<Provider> = serde_json::from_str(&read_private(&sso_file)?)
                    .map_err(|_| anyhow::anyhow!("invalid SSO configuration"))?;
                let sso = if let Some(ca_file) = sso_ca_file {
                    let bundle = read(&ca_file)?;
                    Sso::with_oidc_ca(store, providers, utc_seconds, Some(bundle.as_bytes()))
                        .context("invalid OIDC CA bundle or SSO configuration")?
                } else {
                    Sso::new(store, providers, utc_seconds)?
                };
                app = app.merge(sso.router());
            }
            let listener = tokio::net::TcpListener::bind(listen).await?;
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
            Ok(())
        }
    }
}
