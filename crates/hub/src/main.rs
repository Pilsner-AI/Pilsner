use clap::Parser;
use pilsner_hub::{
    backup::{backup_sqlite, restore_sqlite},
    catalog::IntegrationCatalog,
    http::{self, AppState, GitHubIngress},
    ingress::NativeIngress,
    project_grants::ProjectGrants,
    replies::ReplyWorker,
    store::{self, Store},
};
use std::{net::SocketAddr, path::PathBuf, time::Duration};

mod signal_bridge;

#[derive(Parser)]
#[command(
    name = "pilsner-hub",
    version,
    about = "Pilsner\u{2122} Hub: self-hosted automation"
)]
struct Settings {
    /// Forward direct signal-cli receive notifications from stdin to the configured Hub and exit.
    #[arg(long, conflicts_with_all = ["database","backup_to","restore_from","reply_config","integration_catalog","project_grants"])]
    signal_bridge: bool,
    #[arg(long, env = "PILSNER_HUB_BIND", default_value = "127.0.0.1:7880")]
    bind: SocketAddr,
    /// Externally reachable HTTPS origin for browser approval (defaults to loopback when bound locally).
    #[arg(long, env = "PILSNER_HUB_PUBLIC_ORIGIN")]
    public_origin: Option<String>,
    #[arg(long, env = "PILSNER_HUB_DATABASE")]
    database: Option<PathBuf>,
    /// Write a consistent SQLite snapshot to a new file and exit.
    #[arg(long, requires = "database", conflicts_with = "restore_from")]
    backup_to: Option<PathBuf>,
    /// Restore a standalone SQLite snapshot to a new --database file and exit.
    #[arg(long, requires = "database")]
    restore_from: Option<PathBuf>,
    #[arg(long, env = "PILSNER_HUB_GITHUB_ORG")]
    github_org: Option<String>,
    #[arg(long, env = "PILSNER_HUB_GITHUB_CONNECTION", default_value = "github")]
    github_connection: String,
    #[arg(long, env = "PILSNER_HUB_REPLY_CONFIG")]
    reply_config: Option<PathBuf>,
    #[arg(long, env = "PILSNER_HUB_PROJECT_GRANTS")]
    project_grants: Option<PathBuf>,
    #[arg(long, env = "PILSNER_HUB_INTEGRATION_CATALOG")]
    integration_catalog: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let settings = Settings::parse();
    if settings.signal_bridge {
        return signal_bridge::run().await;
    }
    if settings.backup_to.is_some() || settings.restore_from.is_some() {
        anyhow::ensure!(
            std::env::var_os("PILSNER_HUB_POSTGRES_URL").is_none(),
            "SQLite recovery cannot be combined with PILSNER_HUB_POSTGRES_URL"
        );
        let database = settings.database.as_deref().expect("database is required");
        if let Some(destination) = settings.backup_to {
            backup_sqlite(database, &destination)?;
            println!("Hub SQLite snapshot created.");
        } else if let Some(snapshot) = settings.restore_from {
            restore_sqlite(&snapshot, database)?;
            println!("Hub SQLite snapshot restored.");
        }
        return Ok(());
    }
    let token = std::env::var("PILSNER_HUB_BOOTSTRAP_TOKEN")
        .map_err(|_| anyhow::anyhow!("set PILSNER_HUB_BOOTSTRAP_TOKEN to start Hub"))?;
    let postgres = std::env::var_os("PILSNER_HUB_POSTGRES_URL");
    let store = match (settings.database, postgres) {
        (Some(path), None) => Store::open(&path, &token)?,
        (None, Some(dsn)) => {
            let dsn = dsn
                .into_string()
                .map_err(|_| anyhow::anyhow!("PILSNER_HUB_POSTGRES_URL must be valid UTF-8"))?;
            Store::open_postgres(&dsn, &token)?
        }
        _ => anyhow::bail!("configure either --database (SQLite) or PILSNER_HUB_POSTGRES_URL"),
    };
    let integration = match (
        settings.github_org,
        std::env::var("PILSNER_HUB_GITHUB_SECRET").ok(),
    ) {
        (None, None) => None,
        (Some(org), Some(secret)) => {
            anyhow::ensure!(
                secret.len() >= 24,
                "GitHub webhook secret must be at least 24 bytes"
            );
            anyhow::ensure!(
                pilsner_hub::model::valid_slug(&org)
                    && pilsner_hub::model::valid_slug(&settings.github_connection),
                "invalid GitHub organization or connection slug"
            );
            Some(GitHubIngress {
                org,
                connection: settings.github_connection,
                secret: secret.into_bytes(),
            })
        }
        _ => anyhow::bail!("configure both the GitHub organization and webhook secret"),
    };
    let native = NativeIngress::from_env()?;
    let catalog = settings
        .integration_catalog
        .as_deref()
        .map(|path| IntegrationCatalog::open(path, integration.as_ref(), &native))
        .transpose()?
        .unwrap_or_default();
    let grants = settings
        .project_grants
        .as_deref()
        .map(ProjectGrants::open)
        .transpose()?
        .unwrap_or_default();
    let listener = tokio::net::TcpListener::bind(settings.bind).await?;
    let login = http::LoginOrigin::new(settings.public_origin.as_deref(), listener.local_addr()?)?;
    let outbound = settings
        .reply_config
        .as_deref()
        .map(ReplyWorker::open)
        .transpose()?
        .map(|worker| std::sync::Arc::new(worker.with_public_origin(login.clone().into_url())));
    let replies = outbound.clone().map(|outbound| {
        let store = store.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if outbound.tick(&store).await.is_err() {
                    eprintln!("Hub reply worker could not process its queue.");
                }
            }
        })
    });
    let scheduler = store.clone();
    let clock = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let scheduler = scheduler.clone();
            if let Err(error) =
                tokio::task::spawn_blocking(move || scheduler.tick(store::now_ms())).await?
            {
                eprintln!("Hub scheduler could not update its database: {error}");
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), tokio::task::JoinError>(())
    });
    let mut router =
        http::router_with_catalog(AppState { store, integration }, native, grants, catalog)
            .layer(axum::Extension(login));
    if let Some(outbound) = outbound {
        router = router.layer(axum::Extension(outbound));
    }
    eprintln!("Pilsner Hub listening on {}", listener.local_addr()?);
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    clock.abort();
    if let Some(replies) = replies {
        replies.abort();
    }
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        if let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! { _=tokio::signal::ctrl_c()=>{},_=terminate.recv()=>{} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
