//! Authenticated, loopback-first development host.
pub mod access;
mod activity;
mod agent_completion;
mod agent_config;
mod agent_delete;
mod agent_import;
mod agent_lifecycle;
mod agent_reload;
mod agent_sender;
mod agent_switch;
mod attachments;
mod attention;
mod change_request_watches;
mod checkout_scope;
mod config;
#[cfg(unix)]
#[doc(hidden)]
pub mod config_home;
mod daemon_status;
mod desktop_tickets;
mod diagnostics;
mod dictation;
mod dispatch;
mod downloads;
mod execution;
mod health;
mod index;
mod inline_images;
mod mcp_actions;
mod mcp_create;
mod mcp_hosts;
mod mcp_permissions;
mod operational_log;
pub use operational_log::{install_operational_tracing, operational_failure};
mod password;
pub use password::create_password_verifier;
mod permissions;
mod profiles;
mod project_clone;
mod project_delete;
pub use project_clone::validate_clone_repository;
mod project_icon_image;
mod prompts;
mod provider_diagnostic;
mod provider_options;
mod provider_tools;
mod recovery;
mod reload;
pub use recovery::{backup_database, restore_database};
pub use reload::INVALID_MODE_TRANSITIONS;
mod rewind;
mod scheduled_runs;
mod scripts;
mod terminal_activity;
mod terminals;
#[cfg(test)]
extern crate self as pilsner_daemon;
#[cfg(test)]
#[path = "../tests/support/daemon_fixture.rs"]
mod daemon_fixture;
mod upload_frames;
mod upload_maintenance;
pub use upload_maintenance::maintain_uploads;
mod upload_store;
mod uploads;
mod usage;
mod voice;
mod wire;
mod workspace_actions;
mod workspace_setup;
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    extract::{State, WebSocketUpgrade},
    response::IntoResponse,
    routing::get,
    serve::ListenerExt,
};
pub use config::{Config, Endpoint, ProviderConfig, init_home, read_endpoint};
use fs2::FileExt;
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::{collections::HashMap, fs, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{Mutex, broadcast, mpsc, oneshot, watch};
use tower_http::services::{ServeDir, ServeFile};

pub const DEFAULT_LISTEN: &str = "127.0.0.1:7878";
type Work = Box<dyn FnOnce(&mut Store) + Send>;

const CHECKPOINT_CHANGES: u64 = 256;

struct BackgroundCheckpoint {
    stop: Arc<std::sync::atomic::AtomicBool>,
    wake: std::sync::mpsc::SyncSender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl BackgroundCheckpoint {
    fn start(path: &std::path::Path, server_id: &str) -> Result<Self> {
        let connection = pilsner_storage::WalCheckpoint::open(path, server_id)?;
        let (wake, pending) = std::sync::mpsc::sync_channel(1);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::Builder::new()
            .name("pilsner-checkpoint".to_owned())
            .spawn(move || {
                while pending.recv().is_ok() && !stopping.load(std::sync::atomic::Ordering::Acquire)
                {
                    if connection.passive().is_err() {
                        tracing::debug!("background SQLite checkpoint did not complete");
                    }
                }
            })?;
        Ok(Self {
            stop,
            wake,
            thread: Some(thread),
        })
    }

    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.store(true, std::sync::atomic::Ordering::Release);
            let _ = self.wake.try_send(());
            if thread.join().is_err() {
                tracing::warn!("background SQLite checkpoint thread stopped unexpectedly");
            }
        }
    }
}

impl Drop for BackgroundCheckpoint {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
struct Database(mpsc::Sender<Work>);
impl Database {
    fn new(mut store: Store, checkpoint: Option<&BackgroundCheckpoint>) -> Self {
        let (tx, mut rx) = mpsc::channel::<Work>(256);
        let wake = checkpoint.map(|worker| worker.wake.clone());
        std::thread::spawn(move || {
            let mut checkpoint_at = store.total_changes();
            while let Some(f) = rx.blocking_recv() {
                f(&mut store);
                if let Some(wake) = &wake {
                    let current = store.total_changes();
                    if current.saturating_sub(checkpoint_at) >= CHECKPOINT_CHANGES {
                        checkpoint_at = current;
                        // One notification is enough, even when SQLite is still processing
                        // the previous checkpoint. The default autocheckpoint remains active.
                        let _ = wake.try_send(());
                    }
                }
            }
            let _ = store.checkpoint();
        });
        Self(tx)
    }
    async fn call<R: Send + 'static>(
        &self,
        op: impl FnOnce(&mut Store) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let (tx, rx) = oneshot::channel();
        self.0
            .send(Box::new(move |db| {
                let _ = tx.send(op(db));
            }))
            .await
            .map_err(|_| anyhow::anyhow!("host database closed"))?;
        rx.await?
    }
}

struct Host {
    started: std::time::Instant,
    started_at: chrono::DateTime<chrono::Utc>,
    listen: std::net::SocketAddr,
    archive_epoch: String,
    label_generation: String,
    directories: wire::directory_sync::Indexes,
    archive_queries: Arc<tokio::sync::Semaphore>,
    policy: Arc<dyn access::AccessPolicy>,
    grants: access::DispatchGrants,
    completion: agent_completion::Registrations,
    db: Database,
    server_id: String,
    home: PathBuf,
    token: String,
    desktop_tickets: desktop_tickets::Tickets,
    downloads: downloads::Downloads,
    history_reads: tokio::sync::Semaphore,
    forge_reads: tokio::sync::Semaphore,
    config: tokio::sync::RwLock<config::Settings>,
    // Under a launch override only, remember the last successfully read listen value.
    reload_lock: Mutex<Option<String>>,
    remote_listener: bool,
    password_checks: Arc<tokio::sync::Semaphore>,
    password_sessions: watch::Sender<password::FileRevision>,
    stop: watch::Sender<bool>,
    events: broadcast::Sender<Value>,
    presence: attention::Presence,
    workers: Mutex<HashMap<String, execution::Worker>>,
    agent_reloads: agent_reload::Reloads,
    agent_target_edits: Arc<Mutex<()>>,
    agent_imports: tokio::sync::Semaphore,
    terminals: pilsner_terminal_bridge::TerminalCatalog,
    terminal_activity: Arc<terminal_activity::Monitor>,
    script_ports: Arc<Mutex<scripts::Ports>>,
    project_edits: Arc<tokio::sync::Semaphore>,
    project_clones: tokio::sync::Semaphore,
    setup_runs: workspace_setup::Runs,
    watches: change_request_watches::Watches,
    background: wire::background_work::Inventory,
    voice: voice::Outputs,
    health: health::Monitor,
    files: pilsner_workspace_bridge::Bridge,
    index: index::WorkspaceIndex,
    usage: pilsner_usage::UsageService,
}
impl Host {
    fn request_stop(&self) {
        self.stop.send_replace(true);
    }
}
async fn upgrade(
    State(host): State<Arc<Host>>,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let browser_origin = headers
        .get(axum::http::header::ORIGIN)
        .filter(|value| value.len() <= 2048)
        .cloned();
    // Browser clients offer a bearer subprotocol for legacy servers. Admission still
    // requires a matching hello credential; only negotiate the configured password.
    let offered = ws
        .requested_protocols()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| value.strip_prefix("paseo.bearer."))
        .filter(|pw| {
            pw.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_|~".contains(&b))
        })
        .map(str::to_owned);
    let upgrade = match offered.as_deref() {
        Some(candidate) => match host.password_login(candidate).await {
            Some(lease) => password::Upgrade::Verified(lease),
            None => password::Upgrade::Refused,
        },
        None => password::Upgrade::HelloOnly,
    };
    let protocol = offered
        .filter(|_| matches!(upgrade, password::Upgrade::Verified(_)))
        .map(|pw| format!("paseo.bearer.{pw}"));
    ws.protocols(protocol)
        .max_message_size(100 * 1024 * 1024)
        .max_frame_size(100 * 1024 * 1024)
        .on_upgrade(move |socket| wire::session(socket, host, upgrade, browser_origin))
}

pub async fn serve(home: PathBuf, listen: Option<String>, web: Option<PathBuf>) -> Result<()> {
    serve_with_policy(home, listen, web, Arc::new(access::Community)).await
}

pub async fn serve_with_policy(
    home: PathBuf,
    listen: Option<String>,
    web: Option<PathBuf>,
    policy: Arc<dyn access::AccessPolicy>,
) -> Result<()> {
    init_home(&home)?;
    let runtime = home.join("runtime");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runtime.join("host.lock"))?;
    lock.try_lock_exclusive()
        .context("another daemon is using this home")?;
    let config = config::Settings::for_launch(&home, web.as_deref())?;
    let overridden_listen = listen.as_ref().map(|_| config.listen.clone());
    let addr: std::net::SocketAddr = listen.unwrap_or_else(|| config.listen.clone()).parse()?;
    ensure!(
        addr.ip().is_loopback() || config.allow_remote,
        "remote binding needs allowRemote in config.json and an authenticated transport"
    );
    let db_path = home.join("data/pilsner.db");
    let mut store = Store::open_with_backups(&db_path, &home.join("backups"))?;
    let missing = recovery::check_worktrees(&home, &store)?;
    if missing.count != 0 {
        operational_log::checkout_missing(missing.count);
    }
    workspace_setup::recover(&home, &mut store).await?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let server_id = store.server_id()?;
    let count = store.recover()?;
    if count > 0 {
        operational_log::agents_recovered(count);
    }
    let token = config::local_token(&runtime)?;
    let (stop, mut stopping) = watch::channel(false);
    let (completion, completion_calls) = agent_completion::Registrations::new();
    // Declared after the home lock so early returns also join before releasing it.
    let mut checkpoint = match BackgroundCheckpoint::start(&db_path, &server_id) {
        Ok(worker) => Some(worker),
        Err(_) => {
            tracing::warn!(
                "background SQLite checkpoint unavailable; using automatic checkpointing"
            );
            None
        }
    };
    let host = Arc::new(Host {
        started: std::time::Instant::now(),
        started_at: chrono::Utc::now(),
        listen: bound,
        archive_epoch: pilsner_domain::id("archive"),
        label_generation: pilsner_domain::id("labels"),
        directories: Default::default(),
        archive_queries: Arc::new(tokio::sync::Semaphore::new(4)),
        usage: pilsner_usage::UsageService::new(&home, true),
        policy,
        grants: Default::default(),
        completion,
        db: Database::new(store, checkpoint.as_ref()),
        watches: change_request_watches::Watches::open(&home),
        background: Default::default(),
        voice: Default::default(),
        home,
        server_id: server_id.clone(),
        token,
        desktop_tickets: Default::default(),
        downloads: Default::default(),
        history_reads: tokio::sync::Semaphore::new(4),
        forge_reads: tokio::sync::Semaphore::new(16),
        password_checks: Arc::new(tokio::sync::Semaphore::new(4)),
        password_sessions: watch::channel(config.file_revision.clone()).0,
        config: tokio::sync::RwLock::new(config),
        reload_lock: Mutex::new(overridden_listen),
        remote_listener: !addr.ip().is_loopback(),
        stop,
        events: broadcast::channel(1024).0,
        presence: Default::default(),
        workers: Mutex::new(HashMap::new()),
        agent_reloads: Default::default(),
        agent_target_edits: Default::default(),
        agent_imports: tokio::sync::Semaphore::new(4),
        terminals: Default::default(),
        terminal_activity: Default::default(),
        script_ports: Default::default(),
        project_edits: Arc::new(tokio::sync::Semaphore::new(8)),
        project_clones: tokio::sync::Semaphore::new(project_clone::LIMIT as usize),
        setup_runs: Default::default(),
        health: Default::default(),
        files: Default::default(),
        index: Default::default(),
    });
    if let Ok(Some(client)) = host.existing_worker().await {
        let _ = host.observe_terminals(&client).await;
    }
    let relay = if let Some(url) = host.config.read().await.relay_url.as_deref() {
        use pilsner_host_links::{Owner, RelayEndpoint, RelayHost};
        let owner = Owner::open(&host.home.join("identities/links"), &host.server_id)?;
        let relay = RelayHost::new(owner, RelayEndpoint::parse(url)?);
        let mut stop = host.stop.subscribe();
        let linked = host.clone();
        Some(tokio::spawn(async move {
            relay
                .serve(
                    async move {
                        let _ = stop.changed().await;
                    },
                    move |ctx, op| {
                        let linked = linked.clone();
                        async move {
                            let (action, args) = op.rpc();
                            linked.policy.authorize(
                                access::Origin::Device,
                                Some(&ctx.device_id),
                                action,
                                &args,
                            )?;
                            let principal = access::Principal {
                                origin: access::Origin::Device,
                                session: Some(ctx.device_id.clone().into()),
                            };
                            linked
                                .dispatch(
                                    &principal,
                                    action,
                                    args,
                                    format!("{}:{}", ctx.device_id, ctx.key),
                                )
                                .await
                        }
                    },
                )
                .await
        }))
    } else {
        None
    };
    let mut router = Router::new()
        .route("/ws", get(upgrade))
        .route("/api/files/download", get(downloads::serve))
        .route(
            "/healthz",
            get(|| async { axum::Json(json!({"status":"ok"})) }),
        )
        .with_state(host.clone());
    if let Some(dir) = web {
        router = router
            .fallback_service(ServeDir::new(&dir).fallback(ServeFile::new(dir.join("index.html"))));
    }
    let ep = Endpoint {
        listen: bound.to_string(),
        pid: std::process::id(),
        server_id,
    };
    config::publish(&runtime, &ep)?;
    let completion_monitor = tokio::spawn(host.clone().wake_completion_callers(completion_calls));
    let service_monitor = tokio::spawn(host.clone().watch_scripts());
    let forge_monitor = tokio::spawn(host.clone().poll_watches());
    let background_monitor = tokio::spawn(host.clone().poll_background_work());
    operational_log::ready();
    let shutdown = host.clone();
    // Small terminal frames must not wait for the previous TCP segment's ACK.
    let listener = listener.tap_io(|stream| {
        if let Err(err) = stream.set_nodelay(true) {
            tracing::debug!(%err, "failed to disable Nagle on an incoming connection");
        }
    });
    let result = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            #[cfg(unix)]
            let terminate = async {
                if let Ok(mut s) =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            #[cfg(not(unix))]
            let terminate = std::future::pending::<()>();
            tokio::select! {_=stopping.changed()=>{},_=tokio::signal::ctrl_c()=>{},_=terminate=>{}}
            shutdown.request_stop();
        })
        .await;
    operational_log::shutdown();
    host.request_stop();
    // Let active clones reap Git and record interruption before closing the database.
    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        host.project_clones.acquire_many(project_clone::LIMIT),
    )
    .await;
    host.terminal_activity.shutdown().await;
    host.setup_runs.shutdown().await;
    completion_monitor.await?;
    service_monitor.await?;
    forge_monitor.await?;
    background_monitor.await?;
    if let Some(task) = relay {
        task.await??;
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), host.stop_workers()).await;
    let settings = host.config.write().await;
    for workspace in &settings.trusted_workspaces {
        settings.tunnels.close_workspace(workspace).await;
    }
    drop(settings);
    if let Some(worker) = &mut checkpoint {
        worker.stop();
    }
    host.db.call(|db| db.checkpoint()).await?;
    let _ = fs::remove_file(runtime.join("endpoint.json"));
    drop(lock);
    result?;
    operational_log::stopped();
    Ok(())
}
