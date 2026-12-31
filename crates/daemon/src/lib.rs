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
mod checkpoint_diagnostics;
mod child_delegation;
mod config;
#[cfg(unix)]
#[doc(hidden)]
pub mod config_home;
mod daemon_status;
mod db_checkpoint;
mod deployment;
mod desktop_tickets;
mod diagnostics;
mod dictation;
mod dispatch;
mod downloads;
mod execution;
mod experiment_evaluator;
mod health;
mod hostnames;
pub mod mobile_push;
mod network_tunnel;
mod speech_settings;
mod web_index;
pub use hostnames::parse_hostnames;
mod index;
mod inline_images;
mod log_settings;
mod mcp_actions;
mod mcp_create;
mod mcp_hosts;
mod mcp_permissions;
mod mcp_swarm_parent;
mod operational_log;
mod orchestration_tools;
pub use log_settings::DEFAULT_LOG_PATH;
pub use operational_log::{install_operational_tracing, operational_failure};
mod password;
pub use password::{Standalone, create_password_verifier};
mod permissions;
mod profiles;
mod project_clone;
mod project_delete;
pub use project_clone::validate_clone_repository;
mod project_icon_image;
mod projectless_workspace;
mod prompts;
mod provider_diagnostic;
mod provider_installation;
mod provider_options;
mod provider_tools;
mod recovery;
mod reload;
mod tailscale;
pub use recovery::{backup_database, restore_database};
pub use reload::INVALID_MODE_TRANSITIONS;
mod rewind;
mod scheduled_runs;
mod scripts;
#[cfg(target_os = "linux")]
mod skills;
mod startup_recovery;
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
use tower_http::services::ServeDir;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:7878";
type Work = Box<dyn FnOnce(&mut Store) + Send>;

#[derive(Clone)]
struct Database(
    mpsc::Sender<Work>,
    Option<Arc<checkpoint_diagnostics::CheckpointDiagnostics>>,
);
impl Database {
    fn new(
        mut store: Store,
        db_path: &std::path::Path,
        checkpoint: Option<&db_checkpoint::BackgroundCheckpoint>,
        diagnostics: Option<Arc<checkpoint_diagnostics::CheckpointDiagnostics>>,
    ) -> Result<Self> {
        let (tx, mut rx) = mpsc::channel::<Work>(256);
        let wake = checkpoint.map(db_checkpoint::BackgroundCheckpoint::notification);
        let mut schedule = db_checkpoint::CheckpointSchedule::new(&store, db_path, wake)?;
        std::thread::spawn(move || {
            schedule.at_start(&store);
            while let Some(f) = rx.blocking_recv() {
                f(&mut store);
                schedule.after_work(&store);
            }
            let _ = store.checkpoint();
        });
        Ok(Self(tx, diagnostics))
    }
    // Capture the submitting site before entering the async body.
    #[track_caller]
    fn call<R: Send + 'static>(
        &self,
        op: impl FnOnce(&mut Store) -> Result<R> + Send + 'static,
    ) -> impl Future<Output = Result<R>> + '_ {
        let source = std::panic::Location::caller();
        async move {
            let (tx, rx) = oneshot::channel();
            let work: Work = if let Some(diagnostics) = self.1.clone() {
                // Include waiting for admission to the bounded writer queue.
                let queued = std::time::Instant::now();
                Box::new(move |db| {
                    let started = std::time::Instant::now();
                    let result = op(db);
                    diagnostics.writer(source, queued, started, std::time::Instant::now());
                    let _ = tx.send(result);
                })
            } else {
                Box::new(move |db| {
                    let _ = tx.send(op(db));
                })
            };
            self.0
                .send(work)
                .await
                .map_err(|_| anyhow::anyhow!("host database closed"))?;
            rx.await?
        }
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
    child_delegations: child_delegation::Grants,
    child_launches: child_delegation::Launches,
    completion: agent_completion::Registrations,
    db: Database,
    server_id: String,
    home: PathBuf,
    token: String,
    desktop_tickets: desktop_tickets::Tickets,
    network_tunnel: network_tunnel::Service,
    browser_hosts: wire::browser_hosts::Broker,
    downloads: downloads::Downloads,
    history_reads: tokio::sync::Semaphore,
    experiment_slots: Arc<tokio::sync::Semaphore>,
    forge_reads: tokio::sync::Semaphore,
    config: tokio::sync::RwLock<config::Settings>,
    // Under a launch override only, remember the last successfully read listen value.
    reload_lock: Mutex<Option<String>>,
    deployment: deployment::Deployment,
    remote_listener: bool,
    tailscale: tailscale::Controller,
    password_checks: Arc<tokio::sync::Semaphore>,
    password_sessions: password::Sessions,
    stop: watch::Sender<bool>,
    supervisor: Option<ReserveRestart>,
    restart: std::sync::Mutex<Option<RestartPlan>>,
    updater: Option<DaemonUpdater>,
    events: broadcast::Sender<Value>,
    provider_updates: provider_installation::Updates,
    presence: attention::Presence,
    workers: Mutex<HashMap<String, execution::Worker>>,
    mock_rejections: Arc<std::sync::Mutex<HashMap<String, u8>>>,
    idle_runtime_cleanup: watch::Sender<bool>,
    agent_reloads: agent_reload::Reloads,
    agent_target_edits: Arc<Mutex<()>>,
    agent_imports: tokio::sync::Semaphore,
    terminals: pilsner_terminal_bridge::TerminalCatalog,
    terminal_admission: tokio::sync::RwLock<()>,
    // Only one caller may launch the host terminal worker. Other terminal
    // operations can continue sharing the admission read lock, but concurrent
    // first-use launches race on the private worker record.
    terminal_launch: Mutex<()>,
    terminal_activity: Arc<terminal_activity::Monitor>,
    script_ports: Arc<Mutex<scripts::Ports>>,
    script_waits: tokio::sync::Semaphore,
    project_edits: Arc<tokio::sync::Semaphore>,
    creation_slots: Arc<tokio::sync::Semaphore>,
    settings_slots: Arc<tokio::sync::Semaphore>,
    #[cfg(target_os = "linux")]
    skill_jobs: skills::Jobs,
    creation_starts: wire::creation::Starts,
    memory_previews: wire::memory::Previews,
    project_clones: tokio::sync::Semaphore,
    pairing_issuer: watch::Sender<Option<Arc<wire::pairing::Issuer>>>,
    #[cfg(unix)]
    hub_pickups: wire::hub_pickup::Pickups,
    #[cfg(unix)]
    hub_swarm_pickups: wire::hub_swarm::Pickups,
    setup_runs: workspace_setup::Runs,
    watches: change_request_watches::Watches,
    background: wire::background_work::Inventory,
    voice: voice::Outputs,
    health: health::Monitor,
    files: pilsner_workspace_bridge::Bridge,
    index: index::WorkspaceIndex,
    usage: watch::Sender<Arc<pilsner_usage::UsageService>>,
    usage_scopes: usage::Scopes,
}
impl Host {
    fn request_stop(&self) {
        self.stop.send_replace(true);
    }

    async fn prepare_restart(&self) -> Option<RestartReservation> {
        let supervisor = self.supervisor.clone()?;
        let endpoint = Endpoint {
            listen: self.listen.to_string(),
            pid: std::process::id(),
            server_id: self.server_id.clone(),
            log_path: None,
        };
        tokio::task::spawn_blocking(move || supervisor(&endpoint))
            .await
            .ok()?
    }

    fn request_restart(&self, reservation: RestartReservation) -> bool {
        self.request_replacement((reservation, None))
    }

    fn request_replacement(&self, plan: RestartPlan) -> bool {
        // A concurrent shutdown must not be turned into a restart. Only the
        // first transition may transfer the lifecycle lock to the supervisor.
        self.stop.send_if_modified(|stopping| {
            if *stopping {
                return false;
            }
            let Ok(mut permit) = self.restart.lock() else {
                return false;
            };
            *permit = Some(plan);
            *stopping = true;
            true
        })
    }
}
async fn upgrade(
    State(host): State<Arc<Host>>,
    ingress: Option<axum::Extension<tailscale::Ingress>>,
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
        .on_upgrade(move |socket| {
            wire::session(
                socket,
                host,
                upgrade,
                browser_origin,
                ingress.map(|value| value.0),
            )
        })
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
    serve_inner(home, listen, web, policy, None, None, None)
        .await
        .map(|_| ())
}

/// Run the standalone binary with its configured operational log sinks.
pub async fn serve_standalone(
    home: PathBuf,
    listen: Option<String>,
    web: Option<PathBuf>,
    options: Standalone,
) -> Result<()> {
    serve_inner(
        home,
        listen,
        web,
        Arc::new(access::Community),
        None,
        None,
        Some(options),
    )
    .await
    .map(|_| ())
}

/// Held from preflight through shutdown and replacement readiness.
pub type RestartReservation = Box<dyn Send>;
/// The installer retains rollback information until the replacement is ready.
pub struct PendingDaemonUpdate {
    pub executable: PathBuf,
    pub version: String,
    pub commit: Box<dyn FnOnce() + Send>,
}
pub type UpdateAuthorization = Box<dyn Fn() -> bool + Send>;
pub type InstallDaemonUpdate =
    Box<dyn FnOnce(UpdateAuthorization) -> Result<PendingDaemonUpdate> + Send>;
pub type DaemonUpdater = Box<
    dyn Fn() -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<InstallDaemonUpdate>> + Send>,
        > + Send
        + Sync,
>;
type RestartPlan = (RestartReservation, Option<PendingDaemonUpdate>);
type ReserveRestart = Arc<dyn Fn(&Endpoint) -> Option<RestartReservation> + Send + Sync>;

struct RestartSupervisor {
    reserve: ReserveRestart,
    updater: Option<DaemonUpdater>,
}

/// Only a background launcher able to verify and replace its own worker
/// should supply a supervisor. A normal stop never returns a reservation.
pub async fn serve_supervised(
    home: PathBuf,
    listen: Option<String>,
    web: Option<PathBuf>,
    options: Standalone,
    reserve: impl Fn(&Endpoint) -> Option<RestartReservation> + Send + Sync + 'static,
    updater: Option<DaemonUpdater>,
) -> Result<Option<(Endpoint, RestartPlan)>> {
    serve_inner(
        home,
        listen,
        web,
        Arc::new(access::Community),
        Some(RestartSupervisor {
            reserve: Arc::new(reserve),
            updater,
        }),
        None,
        Some(options),
    )
    .await
}

async fn serve_inner(
    home: PathBuf,
    listen: Option<String>,
    web: Option<PathBuf>,
    policy: Arc<dyn access::AccessPolicy>,
    supervisor: Option<RestartSupervisor>,
    tailnet: Option<tailscale::Controller>,
    options: Option<Standalone>,
) -> Result<Option<(Endpoint, RestartPlan)>> {
    init_home(&home)?;
    let runtime = home.join("runtime");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runtime.join("host.lock"))?;
    lock.try_lock_exclusive()
        .context("another daemon is using this home")?;
    let standalone = options.is_some();
    let config = config::Settings::for_launch(&home, options.and_then(|o| o.password))?;
    let deployment = deployment::Deployment::resolve(
        &home,
        &config.config,
        listen.as_deref(),
        web.as_deref(),
        standalone,
        standalone && supervisor.is_none(),
    )?;
    let log_path = if standalone {
        operational_log::install(&home, config.log.resolve(&home)?)?
    } else {
        None
    };
    let overridden_listen = deployment.listen_overridden.then(|| config.listen.clone());
    let addr = deployment.address;
    ensure!(
        addr.ip().is_loopback() || config.allow_remote,
        "remote binding needs allowRemote in config.json and an authenticated transport"
    );
    let db_path = home.join("data/pilsner.db");
    let mut store = Store::open_with_backups(&db_path, &home.join("backups"))?;
    store.set_workflow_push_transport(config.workflow_push_transport(addr.ip().is_loopback()))?;
    let missing = recovery::check_worktrees(&home, &store)?;
    if missing.count != 0 {
        operational_log::checkout_missing(missing.count);
    }
    workspace_setup::recover(&home, &mut store).await?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    let server_id = store.server_id()?;
    store.recover_creations()?;
    store.recover_experiments()?;
    store.recover_swarms(&chrono::Utc::now().to_rfc3339())?;
    let recovery = startup_recovery::read(&home, &server_id);
    let candidates = if recovery.enabled() && policy.startup_recovery() && addr.ip().is_loopback() {
        let previous = startup_recovery::prior_token(&home);
        if let Some(previous) = previous
            .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            store.startup_candidates(
                &startup_recovery::generation(&recovery, &previous),
                &config.trusted_workspaces,
            )?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let count = store.recover()?;
    // The agent and experiment ledgers must settle before their parent claims.
    store.recover_swarm_workers(&chrono::Utc::now().to_rfc3339())?;
    store.expire_paired_stops(&chrono::Utc::now().to_rfc3339())?;
    let managed_research_recovery = policy
        .bind(access::Origin::Local)
        .is_ok_and(|origin| origin == access::Origin::ManagedLocal);
    let measurements = if policy.startup_recovery() && addr.ip().is_loopback() {
        let mut pending = store.pending_paired_measurements()?;
        pending.extend(store.pending_measurement_stops()?);
        pending.extend(store.pending_paired_agents()?);
        pending.extend(store.pending_agent_stops()?);
        pending
    } else if managed_research_recovery && addr.ip().is_loopback() {
        let mut pending = store.pending_paired_measurements()?;
        pending.extend(store.pending_measurement_stops()?);
        pending.retain(|(task, _)| {
            task.node
                .paired_measurement
                .as_ref()
                .is_some_and(|pin| pin.managed)
        });
        pending
    } else {
        Vec::new()
    };
    if count > 0 {
        operational_log::agents_recovered(count);
    }
    let token = config::local_token(&runtime)?;
    let (stop, mut stopping) = watch::channel(false);
    let events = broadcast::channel(1024).0;
    let (completion, completion_calls) = agent_completion::Registrations::new(events.clone());
    let checkpoint_diagnostics = checkpoint_diagnostics::CheckpointDiagnostics::from_env();
    // Declared after the home lock so early returns also join before releasing it.
    let mut checkpoint = match db_checkpoint::BackgroundCheckpoint::start(
        &db_path,
        &server_id,
        checkpoint_diagnostics.clone(),
    ) {
        Ok(worker) => Some(worker),
        Err(_) => {
            tracing::warn!(
                "background SQLite checkpoint unavailable; using automatic checkpointing"
            );
            None
        }
    };
    let pairing_issuer = config
        .relay_url
        .as_deref()
        .filter(|_| deployment.foreground_relay.unwrap_or(config.relay_enabled))
        .map(|relay| wire::pairing::Issuer::open(&home, &server_id, relay))
        .transpose()?;
    let child_delegations = child_delegation::Grants::default();
    child_delegations.update(&config);
    let host = Arc::new(Host {
        started: std::time::Instant::now(),
        started_at: chrono::Utc::now(),
        listen: bound,
        archive_epoch: pilsner_domain::id("archive"),
        label_generation: pilsner_domain::id("labels"),
        directories: Default::default(),
        archive_queries: Arc::new(tokio::sync::Semaphore::new(4)),
        usage_scopes: Default::default(),
        usage: watch::channel(Arc::new(pilsner_usage::UsageService::new(
            &home,
            config.usage.enabled,
        )))
        .0,
        policy,
        grants: Default::default(),
        child_delegations,
        child_launches: Default::default(),
        completion,
        db: Database::new(
            store,
            &db_path,
            checkpoint.as_ref(),
            checkpoint_diagnostics.clone(),
        )?,
        watches: change_request_watches::Watches::open(&home),
        background: Default::default(),
        voice: Default::default(),
        tailscale: tailnet.unwrap_or_else(|| tailscale::Controller::new(&home)),
        files: pilsner_workspace_bridge::Bridge::with_trash_home(home.clone()),
        home,
        server_id: server_id.clone(),
        token,
        desktop_tickets: Default::default(),
        network_tunnel: network_tunnel::Service::from_env(),
        browser_hosts: Default::default(),
        downloads: Default::default(),
        history_reads: tokio::sync::Semaphore::new(4),
        experiment_slots: Arc::new(tokio::sync::Semaphore::new(20)),
        forge_reads: tokio::sync::Semaphore::new(16),
        password_checks: Arc::new(tokio::sync::Semaphore::new(4)),
        password_sessions: password::Sessions::new(config.file_revision.clone()),
        idle_runtime_cleanup: watch::channel(config.idle_runtime_cleanup).0,
        config: tokio::sync::RwLock::new(config),
        reload_lock: Mutex::new(overridden_listen),
        deployment,
        remote_listener: !addr.ip().is_loopback(),
        stop,
        supervisor: supervisor
            .as_ref()
            .map(|supervisor| supervisor.reserve.clone()),
        updater: supervisor.and_then(|supervisor| supervisor.updater),
        restart: std::sync::Mutex::new(None),
        events,
        provider_updates: Default::default(),
        presence: Default::default(),
        workers: Mutex::new(HashMap::new()),
        mock_rejections: Default::default(),
        agent_reloads: Default::default(),
        agent_target_edits: Default::default(),
        agent_imports: tokio::sync::Semaphore::new(4),
        terminals: Default::default(),
        terminal_admission: tokio::sync::RwLock::new(()),
        terminal_launch: Mutex::new(()),
        terminal_activity: Default::default(),
        script_ports: Default::default(),
        script_waits: tokio::sync::Semaphore::new(32),
        project_edits: Arc::new(tokio::sync::Semaphore::new(8)),
        creation_slots: Arc::new(tokio::sync::Semaphore::new(wire::creation::LIMIT as usize)),
        settings_slots: Arc::new(tokio::sync::Semaphore::new(16)),
        #[cfg(target_os = "linux")]
        skill_jobs: Default::default(),
        creation_starts: Default::default(),
        memory_previews: Default::default(),
        project_clones: tokio::sync::Semaphore::new(project_clone::LIMIT as usize),
        pairing_issuer: watch::channel(pairing_issuer.map(Arc::new)).0,
        #[cfg(unix)]
        hub_pickups: Default::default(),
        #[cfg(unix)]
        hub_swarm_pickups: Default::default(),
        setup_runs: Default::default(),
        health: Default::default(),
        index: Default::default(),
    });
    #[cfg(unix)]
    let push_monitor = mobile_push::delivery::start(host.clone());
    if let Ok(Some(client)) = host.existing_worker().await {
        let _ = host.observe_terminals(&client).await;
    }
    let relay = {
        let mut issuers = host.pairing_issuer.subscribe();
        let mut stop = host.stop.subscribe();
        let linked = host.clone();
        tokio::spawn(async move {
            loop {
                let issuer = tokio::select! {
                    biased;
                    _ = stop.wait_for(|stopped| *stopped) => return Ok::<(), anyhow::Error>(()),
                    current = issuers.wait_for(Option::is_some) => current?.clone(),
                };
                let relay = issuer.expect("waited for an enabled relay").relay_host();
                let linked = linked.clone();
                relay
                    .serve(
                        async {
                            tokio::select! {
                                _ = stop.wait_for(|stopped| *stopped) => {},
                                _ = issuers.changed() => {},
                            }
                        },
                        move |ctx, op| {
                            let linked = linked.clone();
                            async move {
                                let principal = access::Principal {
                                    origin: access::Origin::Device,
                                    session: Some(ctx.device_id.clone().into()),
                                };
                                if let pilsner_host_links::Operation::DirectoryRead { request } =
                                    &op
                                {
                                    return wire::paired_read::read(&linked, &principal, request)
                                        .await;
                                }
                                if let pilsner_host_links::Operation::Experiment { request } = &op {
                                    return wire::experiments::paired_request(
                                        &linked, &principal, request,
                                    )
                                    .await;
                                }
                                if let pilsner_host_links::Operation::PairedMeasurement {
                                    request,
                                } = &op
                                {
                                    return wire::experiments::paired_measurement(
                                        &linked, &principal, request, false,
                                    )
                                    .await;
                                }
                                if let pilsner_host_links::Operation::ManagedResearch { request } =
                                    &op
                                {
                                    return wire::experiments::paired_measurement(
                                        &linked, &principal, request, true,
                                    )
                                    .await;
                                }
                                #[cfg(unix)]
                                if let pilsner_host_links::Operation::ManagedHubResearch {
                                    request,
                                } = &op
                                {
                                    return wire::experiments::managed_hub_research(
                                        &linked, &principal, request,
                                    )
                                    .await;
                                }
                                if let pilsner_host_links::Operation::PairedAgent { request } = &op
                                {
                                    return wire::swarm::paired_agent::request(
                                        &linked, &principal, request,
                                    )
                                    .await;
                                }
                                if let pilsner_host_links::Operation::Memory { request } = &op {
                                    return wire::memory::paired_request(
                                        &linked, &principal, request,
                                    )
                                    .await;
                                }
                                if let pilsner_host_links::Operation::SwarmHandoffs { request } =
                                    &op
                                {
                                    return wire::paired_workspace_read::handoffs(
                                        &linked, &principal, request,
                                    )
                                    .await;
                                }
                                if let pilsner_host_links::Operation::PackageInventory { request } =
                                    &op
                                {
                                    return wire::paired_workspace_read::packages(
                                        &linked, &principal, request,
                                    )
                                    .await;
                                }
                                if let pilsner_host_links::Operation::Swarm { request } = &op {
                                    return wire::swarm::paired_request(
                                        &linked, &principal, request,
                                    )
                                    .await;
                                }
                                if let pilsner_host_links::Operation::ToolRead { method, args } =
                                    &op
                                {
                                    return linked.paired_tool_read(&principal, method, args).await;
                                }
                                if let pilsner_host_links::Operation::QueuePrompt {
                                    id,
                                    prompt,
                                    message_id,
                                } = &op
                                {
                                    return wire::paired_queue::queue(
                                        &linked, &principal, ctx.scope, id, prompt, message_id,
                                    )
                                    .await;
                                }
                                let (action, args) = op.rpc();
                                principal.check(linked.policy.as_ref(), action, &args)?;
                                let mut result = linked
                                    .dispatch(
                                        &principal,
                                        action,
                                        args,
                                        format!("{}:{}", ctx.device_id, ctx.key),
                                    )
                                    .await?;
                                if matches!(op, pilsner_host_links::Operation::Status)
                                    && ctx.scope == pilsner_host_links::Scope::Interact
                                {
                                    result["pairedQueuePrompt"] = json!(true);
                                    result["pairedSwarmAgents"] = json!(1);
                                    let binding = linked.policy.bind(access::Origin::Local);
                                    if cfg!(unix)
                                        && !linked.remote_listener
                                        && linked.listen.ip().is_loopback()
                                        && binding.as_ref().is_ok_and(|origin| {
                                            *origin == access::Origin::ManagedLocal
                                        })
                                        && principal
                                            .check(
                                                linked.policy.as_ref(),
                                                "research.hub-placement.receive",
                                                &Value::Null,
                                            )
                                            .is_ok()
                                    {
                                        result["managedHubResearchReceive"] = json!(1);
                                    }
                                    if cfg!(unix)
                                        && !linked.remote_listener
                                        && linked.listen.ip().is_loopback()
                                        && binding.as_ref().is_ok_and(|origin| {
                                            *origin == access::Origin::ManagedLocal
                                        })
                                        && principal
                                            .check(
                                                linked.policy.as_ref(),
                                                "research.placement.receive",
                                                &Value::Null,
                                            )
                                            .is_ok()
                                    {
                                        result["managedResearchReceive"] = json!(1);
                                    }
                                    let experiments =
                                        wire::experiments::paired_status(&linked, &ctx.device_id)
                                            .await
                                            .unwrap_or(false);
                                    result["pairedExperiments"] = json!(experiments);
                                    if experiments {
                                        result["pairedExperimentSweeps"] = json!(1);
                                        result["pairedSharedMemory"] = json!(1);
                                        result["pairedSwarmHandoffs"] = json!(1);
                                        result["pairedPackageInventory"] = json!(1);
                                        result["pairedSwarm"] = json!(1);
                                        result["pairedSwarmRetry"] = json!(1);
                                        result["pairedSwarmDispatch"] = json!(1);
                                        result["pairedSwarmRunCreation"] = json!(1);
                                        result["pairedSwarmDraftCreation"] = json!(1);
                                        if binding
                                            .as_ref()
                                            .is_ok_and(|origin| *origin == access::Origin::Local)
                                        {
                                            result["pairedSwarmMeasurements"] = json!(1);
                                        }
                                        #[cfg(unix)]
                                        if !linked.remote_listener
                                            && matches!(
                                                linked.policy.bind(access::Origin::Local),
                                                Ok(access::Origin::Local)
                                            )
                                        {
                                            result["pairedHubMeasurements"] = json!(1);
                                        }
                                    }
                                }
                                Ok(result)
                            }
                        },
                    )
                    .await?;
            }
        })
    };
    let router = Router::new()
        .route("/ws", get(upgrade))
        .route("/api/files/download", get(downloads::serve))
        .route(
            "/healthz",
            get(|| async { axum::Json(json!({"status":"ok"})) }),
        );
    #[cfg(unix)]
    let router = if bound.ip().is_loopback() {
        router
            .route("/ws/hub-execution", get(wire::hub_execution::upgrade))
            .route(
                "/api/hub/experiment-dispatch",
                axum::routing::post(wire::hub_experiments::dispatch)
                    .layer(axum::extract::DefaultBodyLimit::max(4096)),
            )
    } else {
        router
    };
    let mut router = router.with_state(host.clone());
    if let Some(dir) = &host.deployment.web {
        let index = web_index::service(dir, host.clone())?;
        router = router
            .route("/", index.clone())
            .route("/index.html", index.clone())
            .fallback_service(ServeDir::new(dir).fallback(index));
    }
    router = router.layer(axum::middleware::from_fn_with_state(
        host.clone(),
        hostnames::check,
    ));
    let ep = Endpoint {
        listen: bound.to_string(),
        pid: std::process::id(),
        server_id,
        log_path,
    };
    config::publish(&runtime, &ep)?;
    let completion_monitor = tokio::spawn(host.clone().wake_completion_callers(completion_calls));
    let service_monitor = tokio::spawn(host.clone().watch_scripts());
    let forge_monitor = tokio::spawn(host.clone().poll_watches());
    let merge_archive_monitor = tokio::spawn(wire::forge::poll_auto_archive(host.clone()));
    let background_monitor = tokio::spawn(host.clone().poll_background_work());
    let swarm_timer = tokio::spawn(wire::swarm::schedule::serve(host.clone()));
    #[cfg(unix)]
    let swarm_reports = tokio::spawn(wire::hub_swarm::recover_reports(host.clone()));
    let tailscale_monitor = tokio::spawn(tailscale::Controller::monitor(host.clone()));
    // Admit new client work only after considering the bounded previous generation.
    host.resume_at_startup(candidates).await;
    wire::swarm::recover_measurements(&host, measurements);
    operational_log::ready();
    let shutdown = host.clone();
    // Small terminal frames must not wait for the previous TCP segment's ACK.
    let listener = listener.tap_io(|stream| {
        if let Err(err) = stream.set_nodelay(true) {
            tracing::debug!(%err, "failed to disable Nagle on an incoming connection");
        }
    });
    let result = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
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
    host.provider_updates.shutdown().await;
    #[cfg(unix)]
    push_monitor.await?;
    // Let active clones reap Git and record interruption before closing the database.
    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        host.project_clones.acquire_many(project_clone::LIMIT),
    )
    .await;
    // Detached creation jobs must publish completion or an uncertain outcome
    // before this home can admit a replacement daemon.
    let _creation_guard = host
        .creation_slots
        .acquire_many(wire::creation::LIMIT)
        .await?;
    host.terminal_activity.shutdown().await;
    host.setup_runs.shutdown().await;
    completion_monitor.await?;
    service_monitor.await?;
    forge_monitor.await?;
    merge_archive_monitor.await?;
    background_monitor.await?;
    swarm_timer.await?;
    #[cfg(unix)]
    swarm_reports.await?;
    tailscale_monitor.await?;
    relay.await??;
    let _ = tokio::time::timeout(Duration::from_secs(10), host.stop_workers()).await;
    let settings = host.config.write().await;
    for workspace in &settings.trusted_workspaces {
        settings.tunnels.close_workspace(workspace).await;
    }
    drop(settings);
    if let Some(worker) = &mut checkpoint {
        worker.stop();
    }
    let final_checkpoint = host.db.call(|db| db.checkpoint()).await;
    if let Some(diagnostics) = checkpoint_diagnostics {
        diagnostics.report();
    }
    final_checkpoint?;
    // The replacement initializes its rotation counter from the active log's
    // length. Finish the old writer before advertising that the home is free.
    if result.is_ok() {
        operational_log::stopped();
    }
    let _ = fs::remove_file(runtime.join("endpoint.json"));
    drop(lock);
    result?;
    let restart = host
        .restart
        .lock()
        .map_err(|_| anyhow::anyhow!("restart state unavailable"))?
        .take();
    Ok(restart.map(|reservation| (ep, reservation)))
}
