#![forbid(unsafe_code)]

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use pilsner_billing::{
    Db,
    api::{App, Download, router},
    fulfillment,
    stripe::{Client, Price, Pricing},
};
use pilsner_enterprise::{http::hex32, license::LicenseVerifier};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use url::Url;
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(about = "Pilsner private test billing and storefront")]
struct Cli {
    #[arg(long)]
    db: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Serve {
        #[arg(long, default_value = "127.0.0.1:8891")]
        listen: SocketAddr,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    CreateAccount {
        organization: String,
    },
    RotateAccessKey {
        organization: String,
    },
    Reconcile {
        #[arg(long)]
        config: PathBuf,
    },
    ExportReceipt {
        organization: String,
    },
    PendingFulfillment {
        #[arg(long, default_value = "")]
        after: String,
        #[arg(long, default_value_t = 100)]
        limit: u32,
    },
    ExportFulfillment {
        organization: String,
        #[arg(long)]
        handoff_key_file: PathBuf,
    },
    ImportFulfillment {
        reply: PathBuf,
        #[arg(long)]
        handoff_key_file: PathBuf,
        #[arg(long)]
        trust_file: PathBuf,
    },
    ExportLicense {
        organization: String,
    },
    ImportLicense {
        organization: String,
        file: PathBuf,
        #[arg(long)]
        trust_file: PathBuf,
    },
    Sales {
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Read private contact inquiries as JSON lines from the local billing database.
    ///
    /// Each call prints at most 100 records in ID order. Use --after with the last ID
    /// to continue. Output contains personal data; keep access and any copy private.
    Contacts {
        /// Continue after this record ID.
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    origin: Url,
    pricing: Pricing,
    #[serde(default)]
    downloads: Vec<Download>,
    #[serde(default)]
    stripe: Option<Credentials>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    restricted_key: String,
    webhook_secret: String,
}

impl Config {
    fn read(path: &Path) -> Result<Self> {
        let metadata = fs::metadata(path)?;
        ensure!(
            metadata.is_file(),
            "billing configuration must be a regular file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o077 == 0,
                "billing configuration must be private"
            );
        }
        let bytes = Zeroizing::new(fs::read(path)?);
        let config: Config = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid billing configuration"))?;
        config.pricing.validate()?;
        let origin = &config.origin;
        ensure!(
            origin.path() == "/"
                && origin.query().is_none()
                && origin.fragment().is_none()
                && origin.host().is_some()
                && origin.username().is_empty()
                && origin.password().is_none()
                && (origin.scheme() == "https"
                    || (origin.scheme() == "http" && origin.host_str() == Some("127.0.0.1"))),
            "invalid public origin"
        );
        ensure!(
            config.downloads.len() <= 30 && config.downloads.iter().all(Download::valid),
            "invalid download catalog"
        );
        if let Some(credentials) = &config.stripe {
            ensure!(
                credentials.webhook_secret.starts_with("whsec_")
                    && credentials.webhook_secret.len() > 12,
                "invalid webhook secret configuration"
            );
        }
        Ok(config)
    }
}

fn preview(listen: SocketAddr) -> Result<Config> {
    Ok(Config {
        origin: format!("http://{listen}/").parse()?,
        pricing: Pricing {
            monthly: Price {
                stripe_price: "price_preview_month".into(),
                display: "Contact sales".into(),
            },
            annual: Price {
                stripe_price: "price_preview_year".into(),
                display: "Contact sales".into(),
            },
            max_machines: 1000,
            checkout_label: "pilsner-preview-fixturex".into(),
        },
        stripe: None,
        downloads: Vec::new(),
    })
}

fn verifier(path: &Path) -> Result<LicenseVerifier> {
    let encoded: BTreeMap<String, String> =
        serde_json::from_slice(&fulfillment::read_file(path, 64 * 1024)?)?;
    let keys = encoded
        .into_iter()
        .map(|(k, v)| Ok((k, hex32(&v)?)))
        .collect::<Result<_>>()?;
    Ok(LicenseVerifier::new(keys)?)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let db = Arc::new(Db::open(&cli.db)?);
    match cli.command {
        Command::CreateAccount { organization } => {
            println!(
                "{}",
                json!({"organization":organization,"access_key":db.create_account(&organization)?})
            );
        }
        Command::RotateAccessKey { organization } => {
            println!(
                "{}",
                json!({"organization":organization,"access_key":db.rotate_token(&organization)?})
            );
        }
        Command::Serve { listen, config } => {
            ensure!(
                listen.ip().is_loopback(),
                "private billing server must bind to loopback"
            );
            let config = match config {
                Some(path) => Config::read(&path)?,
                None => preview(listen)?,
            };
            let (stripe, secret) = match config.stripe {
                Some(keys) => (
                    Some(Client::new(keys.restricted_key)?),
                    Some(Zeroizing::new(keys.webhook_secret)),
                ),
                None => (None, None),
            };
            let app = Arc::new(App {
                db,
                stripe,
                pricing: config.pricing,
                origin: config.origin,
                webhook_secret: secret,
                downloads: config.downloads,
            });
            let listener = tokio::net::TcpListener::bind(listen).await?;
            eprintln!(
                "Serving private billing at http://{}",
                listener.local_addr()?
            );
            axum::serve(listener, router(app))
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
        }
        Command::Reconcile { config } => {
            let config = Config::read(&config)?;
            let client = Client::new(config.stripe.context("Stripe is disabled")?.restricted_key)?;
            let mut failed = 0usize;
            for invoice in db.next_reconciliation_batch()? {
                if let Err(error) = client.reconcile(&db, &config.pricing, &invoice).await {
                    eprintln!("{invoice}: {error}");
                    failed += 1;
                }
            }
            if failed > 0 {
                bail!("{failed} invoice(s) remain queued");
            }
        }
        Command::ExportReceipt { organization } => {
            println!(
                "{}",
                serde_json::to_string(
                    &db.receipt(&organization)?
                        .context("no reconciled invoice")?
                )?
            );
        }
        Command::PendingFulfillment { after, limit } => {
            println!(
                "{}",
                serde_json::to_string(&db.pending_fulfillment(&after, limit)?)?
            );
        }
        Command::ExportFulfillment {
            organization,
            handoff_key_file,
        } => {
            let handoff = fulfillment::read_key(&handoff_key_file)?;
            let receipt = db
                .receipt(&organization)?
                .context("no reconciled invoice")?;
            println!(
                "{}",
                serde_json::to_string(&fulfillment::Request::create(receipt, &handoff)?)?
            );
        }
        Command::ImportFulfillment {
            reply,
            handoff_key_file,
            trust_file,
        } => {
            let handoff = fulfillment::read_key(&handoff_key_file)?;
            let reply: fulfillment::Reply =
                serde_json::from_slice(&fulfillment::read_file(&reply, fulfillment::MAX_REPLY)?)
                    .context("invalid fulfillment reply")?;
            let status = db.import_fulfillment(&reply, &handoff, &verifier(&trust_file)?)?;
            println!("{}", serde_json::to_string(&status)?);
        }
        Command::ExportLicense { organization } => {
            println!(
                "{}",
                db.license(&organization)?.context("no published license")?
            );
        }
        Command::ImportLicense {
            organization,
            file,
            trust_file,
        } => {
            let raw = fulfillment::read_file(&file, fulfillment::MAX_REPLY)?;
            db.import(
                &organization,
                std::str::from_utf8(&raw)?.trim(),
                &verifier(&trust_file)?,
            )?;
        }
        Command::Sales { after } => {
            for record in db.sales(after)? {
                println!("{record}");
            }
        }
        Command::Contacts { after } => {
            for record in db.contacts(after)? {
                println!("{}", serde_json::to_string(&record)?);
            }
        }
    }
    Ok(())
}
