use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use pilsner_enterprise::{
    http::{Management, Role, ScopedCredential, hex32, utc_seconds},
    license::LicenseVerifier,
    policy::PolicyVerifier,
    store::Store,
};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, net::SocketAddr, path::PathBuf, sync::Arc};

#[derive(Parser)]
#[command(about = "Pilsner Enterprise local management")]
struct Cli {
    #[arg(long, value_name = "PATH")]
    db: PathBuf,
    #[arg(long, value_name = "PATH")]
    trust_file: PathBuf,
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
    InstallPolicy {
        organization: String,
        machine: String,
        signed: PathBuf,
    },
    Evaluate {
        organization: String,
        machine: String,
        subject: String,
        action: String,
        resource: String,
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
    Serve {
        #[arg(long, default_value = "127.0.0.1:8890")]
        listen: SocketAddr,
        #[arg(long)]
        credentials_file: PathBuf,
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

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let trust: TrustFile =
        serde_json::from_str(&read(&cli.trust_file)?).context("invalid trust configuration")?;
    let store = Store::open(
        cli.db,
        LicenseVerifier::new(keys(trust.license_keys)?)?,
        PolicyVerifier::new(keys(trust.policy_keys)?, trust.max_lease_seconds)?,
    )?;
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
        Command::InstallPolicy {
            organization,
            machine,
            signed,
        } => print(store.install_policy(&organization, &machine, &read(&signed)?, now)?),
        Command::Evaluate {
            organization,
            machine,
            subject,
            action,
            resource,
        } => print(store.evaluate(&organization, &machine, &subject, &action, &resource, now)?),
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
        Command::Serve {
            listen,
            credentials_file,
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
            let app = Management::new(Arc::new(store), credentials)?.router();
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
