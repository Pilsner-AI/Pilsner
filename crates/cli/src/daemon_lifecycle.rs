//! Manage the selected daemon using its runtime lock and authenticated identity.
mod force;
pub(super) mod onboard;
mod terminal_options;

use crate::{
    agent_lifecycle::Format,
    launch_scope::Scope,
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, anyhow, ensure};
use clap::Args;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{Endpoint, init_home};
use serde_json::{Value, json};
use std::{
    fs::{File, Metadata, OpenOptions, TryLockError},
    io::ErrorKind,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout_at};

const POLL: Duration = Duration::from_millis(50);
const PROBE: Duration = Duration::from_millis(1200);

#[derive(Args, Clone, Default)]
pub(super) struct Launch {
    #[arg(long)]
    listen: Option<String>,
    #[arg(long)]
    web: Option<PathBuf>,
    #[arg(skip)]
    options: pilsner_daemon::Standalone,
}

pub(super) fn prepare(cli: &mut crate::Cli, raw: Option<std::ffi::OsString>) -> Result<()> {
    use crate::{Command::Daemon, Daemon::*};
    if cli.command.is_none() && raw.is_some() {
        cli.command = Some(Daemon(Start(self::Start::default())));
    }
    let launch = match &mut cli.command {
        Some(Daemon(Run {
            launch,
            managed_deployment,
        })) => {
            ensure!(
                managed_deployment.is_none() || raw.is_none(),
                "Managed startup does not accept PILSNER_DAEMON_PASSWORD."
            );
            launch
        }
        Some(Daemon(Start(start))) => &mut start.launch,
        Some(Daemon(Restart(restart))) => &mut restart.start.launch,
        Some(Daemon(BackgroundWorker {
            launch,
            password_from_stdin,
        })) => {
            ensure!(raw.is_none(), "unexpected background password source");
            if *password_from_stdin {
                launch.options =
                    pilsner_daemon::Standalone::read_password(std::io::stdin().lock())?;
            }
            return Ok(());
        }
        Some(Daemon(SetPassword { .. })) if raw.is_some() => {
            anyhow::bail!("The daemon password is managed by PILSNER_DAEMON_PASSWORD");
        }
        _ => return Ok(()),
    };
    if let Some(raw) = raw {
        let value = zeroize::Zeroizing::new(
            raw.into_string()
                .map_err(|_| anyhow!("invalid daemon password"))?,
        );
        launch.options = pilsner_daemon::Standalone::with_password(&value)?;
    }
    Ok(())
}

#[derive(Args, Default)]
pub(super) struct Start {
    #[command(flatten)]
    launch: Launch,
    /// Readiness deadline in seconds.
    #[arg(long, value_parser = deadline)]
    timeout: Option<Duration>,
}

#[derive(Args)]
pub(super) struct Stop {
    /// Keep the terminals running after the daemon shuts down.
    #[arg(long)]
    keep_terminals: bool,
    /// Graceful shutdown deadline in seconds (default: 15).
    #[arg(long, value_parser = deadline)]
    timeout: Option<Duration>,
    /// On Linux, force an acknowledged local daemon to exit after the graceful deadline.
    #[arg(long, conflicts_with = "keep_terminals")]
    force: bool,
    /// Deadline after forcing the confirmed daemon process to exit (default: 3).
    #[arg(long, requires = "force", value_parser = deadline)]
    kill_timeout: Option<Duration>,
}

#[derive(Args)]
pub(super) struct Restart {
    #[command(flatten)]
    start: Start,
    /// Close terminals and restart at the same address through the local supervisor.
    #[arg(long)]
    kill_terminals: bool,
}

pub(super) enum Operation {
    Start(Start),
    Stop(Stop),
    Restart(Restart),
}

fn deadline(raw: &str) -> std::result::Result<Duration, &'static str> {
    let seconds: f64 = raw.parse().map_err(|_| "Expected a number of seconds.")?;
    if !seconds.is_finite() || seconds <= 0.0 || seconds > 600.0 {
        return Err("Timeout must be greater than zero and at most 600 seconds.");
    }
    Ok(Duration::from_millis((seconds * 1000.0).ceil() as u64))
}

pub(super) async fn foreground(
    home: PathBuf,
    host: Option<&str>,
    has_key: bool,
    launch: Launch,
    deployment: Option<PathBuf>,
) -> Result<()> {
    let Some(deployment) = deployment else {
        return worker(home, host, launch, false).await;
    };
    ensure!(
        unscoped() && host.is_none() && !has_key,
        "Managed startup requires an unscoped local Pilsner home."
    );
    check_home(&home)?;
    let (helper, deployment) = crate::license::managed_inputs(&deployment)?;
    init_home(&home)?;
    {
        let _guard = lock(&home).map_err(|Failure(_, message)| anyhow!("{message}"))?;
        ensure!(
            !owned(&home).map_err(|Failure(_, message)| anyhow!("{message}"))?,
            "Stop the current daemon before starting the managed deployment."
        );
        crate::license::mark_managed(&home)?;
    }
    crate::license::run_managed(&helper, &home, &deployment, launch.listen, launch.web).await
}

pub(super) async fn worker(
    home: PathBuf,
    host: Option<&str>,
    launch: Launch,
    background: bool,
) -> Result<()> {
    ensure!(
        unscoped(),
        "Run the daemon outside an agent or workspace launch."
    );
    ensure!(
        host.is_none(),
        "Running a daemon requires a local Pilsner home."
    );
    check_home(&home).map_err(|_| anyhow!(
        "The selected Pilsner home and its runtime directories must be private and must not use symlinks."
    ))?;
    ensure!(!crate::license::is_managed(&home)?, "{MANAGED_START}");
    if !background || !cfg!(unix) {
        return pilsner_daemon::serve_standalone(home, launch.listen, launch.web, launch.options)
            .await
            .map_err(pilsner_daemon::operational_failure);
    }
    let original = home.clone();
    let check = launch.clone();
    let reserve = move |endpoint: &Endpoint| -> Option<pilsner_daemon::RestartReservation> {
        if !desktop_owner(&original) {
            return None;
        }
        let guard = lock(&original).ok()?;
        if !matches_endpoint(&original, endpoint) {
            return None;
        }
        check_launch_listener(&original, &check, Listener::Loopback).ok()?;
        Some(Box::new(guard))
    };
    let updater = crate::release_update::daemon_updater(&home);
    let replacement = pilsner_daemon::serve_supervised(
        home.clone(),
        launch.listen,
        launch.web.clone(),
        launch.options.clone(),
        reserve,
        updater,
    )
    .await
    .map_err(pilsner_daemon::operational_failure)?;
    if let Some((old, (_reservation, update))) = replacement {
        // Keep the original loopback address even if the first launch used
        // port zero. Existing clients reconnect through that exact origin.
        let next = Launch {
            listen: Some(old.listen.clone()),
            web: launch.web,
            options: launch.options,
        };
        ensure!(
            check_home(&home).is_ok_and(|present| present),
            "Daemon home changed during restart"
        );
        if let Some(update) = &update {
            crate::release_update::verify_daemon_replacement(&home, update)
                .map_err(|_| anyhow!("The daemon replacement could not be verified"))?;
        }
        start_local_with_replacement(
            &home,
            next,
            Instant::now() + Duration::from_secs(45),
            Some(&old),
            Listener::Loopback,
            update.as_ref(),
        )
        .await
        .map_err(|Failure(_, message)| anyhow!("{message}"))?;
        if let Some(update) = update {
            (update.commit)();
        }
    }
    Ok(())
}

#[derive(Debug)]
struct Failure(&'static str, &'static str);
type Outcome<T> = std::result::Result<T, Failure>;

const UNSAFE: Failure = Failure(
    "DAEMON_HOME_UNSAFE",
    "The selected Pilsner home or a runtime path is unsafe. Use a private home without symlinks.",
);
const NOT_READY: Failure = Failure(
    "DAEMON_NOT_READY",
    "The daemon owns this home, but its identity and readiness could not be verified.",
);
const REPLACED: Failure = Failure(
    "DAEMON_REPLACED",
    "The daemon or its published endpoint changed during this operation.",
);
const START_FAILED: Failure = Failure(
    "DAEMON_START_FAILED",
    "The daemon exited or never reported ready. Check daemon status and logs.",
);
const MANAGED_START: &str =
    "This home uses a managed deployment. Run pilsner daemon run --managed-deployment PATH.";
const MANAGED_LIFECYCLE: Failure = Failure("DAEMON_MANAGED_DEPLOYMENT_REQUIRED", MANAGED_START);

fn require_unmanaged(home: &Path) -> Outcome<()> {
    match crate::license::is_managed(home) {
        Ok(false) => Ok(()),
        Ok(true) => Err(MANAGED_LIFECYCLE),
        Err(_) => Err(UNSAFE),
    }
}
const STOP_FAILED: Failure = Failure(
    "DAEMON_STOP_NOT_CONFIRMED",
    "Daemon shutdown could not be confirmed. Check daemon status before retrying.",
);
const CONNECT_FAILED: Failure = Failure(
    "DAEMON_UNREACHABLE",
    "Could not connect to the selected daemon. Check daemon status and authentication.",
);

fn unscoped() -> bool {
    Scope::from_env().is_ok_and(|scope| !scope.is_bound())
}

pub(super) fn uploads(home: &Path, cli: &crate::Cli, days: u32, prune: bool) -> Result<()> {
    let output = cli.output();
    let result = if cli.host.is_some()
        || cli.key.is_some()
        || !unscoped()
        || std::env::var_os("PILSNER_AGENT_SERVER_ID").is_some()
    {
        Err(anyhow!(
            "Run upload maintenance locally outside an agent launch, without --host or --key."
        ))
    } else if !owns_home_paths(
        home,
        &[
            "",
            "data",
            "data/pilsner.db",
            "runtime",
            "runtime/host.lock",
            "backups",
        ],
    ) {
        Err(anyhow!(
            "Select an existing private Pilsner home owned by the current user."
        ))
    } else {
        pilsner_daemon::maintain_uploads(home, days, prune)
    };
    // Only the operation-level message is public, not nested SQLite or file errors.
    let data = result.map_err(|err| {
        let message = err.to_string();
        match output {
            Output::Table => anyhow!(message),
            _ => anyhow::Error::new(RenderedError(structured(
                output,
                &json!({
                    "error":{"code":"UPLOAD_MAINTENANCE_FAILED","message":message}
                }),
            ))),
        }
    })?;
    if cli.quiet {
        println!(
            "{}",
            data[if prune {
                "removedCount"
            } else {
                "eligibleCount"
            }]
        );
    } else if matches!(output, Output::Table) {
        println!(
            "Uploads: {} ({} bytes), protected: {}, local backups checked: {}",
            data["totalCount"], data["totalBytes"], data["protectedCount"], data["backupsChecked"]
        );
        if prune {
            println!(
                "Removed {} unreferenced uploads ({} bytes).",
                data["removedCount"], data["removedBytes"]
            );
        } else {
            println!(
                "Dry run: {} unreferenced uploads older than {days} days ({} bytes). Check drafts on other devices before using --prune.",
                data["eligibleCount"], data["eligibleBytes"]
            );
        }
    } else {
        println!("{}", structured(output, &data));
    }
    Ok(())
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    key: Option<&str>,
    op: Operation,
    format: Format,
) -> Result<()> {
    let result = if !unscoped() {
        Err(Failure(
            "DAEMON_LIFECYCLE_SCOPE",
            "Manage the daemon outside an agent or workspace launch.",
        ))
    } else if matches!(&op, Operation::Stop(stop) if stop.force)
        && (host.is_some() || key.is_some())
    {
        Err(Failure(
            "DAEMON_LIFECYCLE_LOCAL_ONLY",
            "--force requires a local owner; omit --host and --key.",
        ))
    } else if matches!(&op, Operation::Stop(stop) if stop.force) && !cfg!(target_os = "linux") {
        Err(force::UNSUPPORTED)
    } else if let Some(mode) = match &op {
        Operation::Stop(stop) if stop.keep_terminals => Some(terminal_options::Mode::Stop),
        Operation::Restart(restart) if restart.kill_terminals => {
            Some(terminal_options::Mode::Restart)
        }
        _ => None,
    } {
        if host.is_some() {
            Err(Failure(
                "DAEMON_LIFECYCLE_LOCAL_ONLY",
                "Explicit terminal options require a local Pilsner home.",
            ))
        } else if key.is_some()
            || matches!(&op, Operation::Restart(restart)
            if restart.start.launch.listen.is_some() || restart.start.launch.web.is_some()
                || restart.start.launch.options.has_password())
        {
            Err(Failure(
                "DAEMON_INVALID_OPTIONS",
                "Explicit terminal options cannot be combined with --key, --listen, --web or a new launch password.",
            ))
        } else {
            let timeout = match op {
                Operation::Stop(stop) => stop.timeout.unwrap_or(Duration::from_secs(15)),
                Operation::Restart(restart) => {
                    restart.start.timeout.unwrap_or(Duration::from_secs(45))
                }
                Operation::Start(_) => unreachable!(),
            };
            terminal_options::execute(home, mode, Instant::now() + timeout).await
        }
    } else {
        match (op, host) {
            (Operation::Stop(stop), Some(host)) => remote_stop(home, host, key, stop).await,
            (Operation::Start(_) | Operation::Restart(_), Some(_)) => Err(Failure(
                "DAEMON_LIFECYCLE_LOCAL_ONLY",
                "Starting or restarting a daemon requires a local Pilsner home.",
            )),
            (op, None) => local(home, key, op).await,
        }
    };
    let report = result.map_err(|Failure(code, message)| {
        if matches!(format.output, Output::Table) {
            anyhow!("{message}")
        } else {
            RenderedError(structured(
                format.output,
                &json!({"error":{"code":code,"message":message}}),
            ))
            .into()
        }
    })?;
    report.render(format);
    Ok(())
}

struct Report {
    view: Value,
    legacy: Value,
    id: String,
    text: String,
}

impl Report {
    fn render(self, format: Format) {
        if format.quiet {
            println!("{}", self.id);
        } else if format.raw_json {
            println!("{}", self.legacy);
        } else if matches!(format.output, Output::Table) {
            println!("{}", self.text);
        } else {
            println!("{}", structured(format.output, &self.view));
        }
    }
}

#[derive(Clone, Copy)]
enum Listener {
    Local,
    Loopback,
}

pub(super) struct Ready {
    pub(super) endpoint: Endpoint,
    snapshot: Value,
    pub(super) client: Client,
}

impl Ready {
    pub(super) fn still_current(&self, home: &Path) -> bool {
        desktop_owner(home)
            && matches!(owned(home), Ok(true))
            && matches_endpoint(home, &self.endpoint)
    }
}

pub(super) async fn desktop_start(
    home: &Path,
    listen: Option<SocketAddr>,
) -> Result<(Ready, bool)> {
    ensure!(
        unscoped(),
        "Open the desktop bridge outside an agent or workspace launch."
    );
    ensure!(
        listen.is_none_or(|addr| addr.ip().is_loopback()),
        "Desktop bridge requires a loopback listener"
    );
    let start = async {
        check_home(home).map_err(|_| UNSAFE)?;
        init_home(home).map_err(|_| UNSAFE)?;
        let _lock = lock(home)?;
        let launch = Launch {
            listen: listen.map(|addr| addr.to_string()),
            web: None,
            options: Default::default(),
        };
        start_local(
            home,
            launch,
            Instant::now() + Duration::from_secs(30),
            None,
            Listener::Loopback,
        )
        .await
    };
    start
        .await
        .map_err(|Failure(_, message)| anyhow!("{message}"))
}

pub(super) async fn desktop_managed_start(
    home: &Path,
    listen: Option<SocketAddr>,
    deployment: &Path,
) -> Result<(Ready, tokio::process::Child)> {
    ensure!(
        unscoped(),
        "Open the desktop bridge outside an agent or workspace launch."
    );
    ensure!(
        listen.is_none_or(|addr| addr.ip().is_loopback()),
        "Desktop bridge requires a loopback listener"
    );
    check_home(home)?;
    let (helper, deployment) = crate::license::managed_inputs(deployment)?;
    init_home(home)?;
    let _guard = lock(home).map_err(|Failure(_, message)| anyhow!("{message}"))?;
    ensure!(
        owns_home_paths(home, &["", "runtime"]),
        "Desktop managed startup requires an owned local home."
    );
    ensure!(
        !owned(home).map_err(|Failure(_, message)| anyhow!("{message}"))?,
        "Stop the current daemon before starting the managed desktop deployment."
    );
    crate::license::mark_managed(home)?;
    let cmd = crate::license::managed_command(
        &helper,
        home,
        &deployment,
        Some(
            listen
                .unwrap_or_else(|| SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                .to_string(),
        ),
        None,
    );
    let mut child = tokio::process::Command::from(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("Could not launch the Pilsner managed host.")?;
    let pid = child
        .id()
        .context("Managed host did not report its process identity.")?;
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end {
        ensure!(
            child.try_wait()?.is_none(),
            "The managed host exited before it was ready."
        );
        if let Some(ready) = probe(home, Some(pid), None, end, Listener::Loopback).await {
            ensure!(
                ready.client.info["pilsnerManagedLocal"] == true,
                "The managed host did not authorize a managed desktop session."
            );
            return Ok((ready, child));
        }
        pause(end).await;
    }
    anyhow::bail!("The managed host did not report ready.")
}

/// Reconnect only to the original published host; never initialize or start it.
pub(super) async fn desktop_reattach_pid(
    home: &Path,
    server: &str,
    pid: Option<u32>,
) -> Option<Ready> {
    let end = Instant::now() + PROBE;
    if !desktop_owner(home) || !owned(home).ok()? {
        return None;
    }
    let ready = probe(home, pid, Some(server), end, Listener::Loopback).await?;
    desktop_owner(home).then_some(ready)
}

fn desktop_owner(home: &Path) -> bool {
    owns_home_paths(
        home,
        &[
            "",
            "runtime",
            "runtime/host.lock",
            "runtime/endpoint.json",
            "runtime/local-credential",
        ],
    )
}

fn owns_home_paths(home: &Path, paths: &[&str]) -> bool {
    if !matches!(check_home(home), Ok(true)) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no arguments and cannot modify process state.
        let uid = unsafe { libc::geteuid() };
        for relative in paths {
            if !matches!(metadata(&home.join(relative)), Ok(Some(meta)) if meta.uid() == uid) {
                return false;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = paths;
    true
}

async fn local(home: &Path, key: Option<&str>, op: Operation) -> Outcome<Report> {
    let exists = check_home(home).map_err(|_| UNSAFE)?;
    match op {
        Operation::Start(start) => {
            let end = Instant::now() + start.timeout.unwrap_or(Duration::from_secs(30));
            init_home(home).map_err(|_| UNSAFE)?;
            let _lock = lock(home)?;
            require_unmanaged(home)?;
            let (ready, spawned) =
                start_local(home, start.launch, end, None, Listener::Local).await?;
            let action = if spawned {
                "started"
            } else {
                "already_running"
            };
            Ok(start_report(home, ready, action))
        }
        Operation::Stop(stop) => {
            let end = Instant::now() + stop.timeout.unwrap_or(Duration::from_secs(15));
            let (pid, forced) = if exists && owned(home)? {
                let _lock = lock(home)?;
                let listener = if stop.force {
                    Listener::Loopback
                } else {
                    Listener::Local
                };
                match wait_ready(home, end, listener).await? {
                    Some(ready) if stop.force => {
                        let pid = ready.endpoint.pid;
                        let forced = stop_with_force(
                            home,
                            ready,
                            end,
                            stop.kill_timeout.unwrap_or(Duration::from_secs(3)),
                        )
                        .await?;
                        (Some(pid), forced)
                    }
                    Some(ready) => (Some(stop_local(home, ready, key, end).await?.0.pid), false),
                    None => (None, false),
                }
            } else {
                (None, false)
            };
            let action = if pid.is_some() {
                "stopped"
            } else {
                "not_running"
            };
            let mut view = json!({
                    "action":action,"home":home,"pid":pid,"forced":forced,"usedLifecycleRpc":pid.is_some()
            });
            let mut legacy = json!({"stopping":pid.is_some()});
            if stop.force {
                legacy["forced"] = json!(forced);
            }
            if forced {
                view["terminalCleanupConfirmed"] = json!(false);
                legacy["terminalCleanupConfirmed"] = json!(false);
            }
            Ok(Report {
                view,
                legacy,
                id: action.into(),
                text: if forced {
                    format!(
                        "Forced stop: {}. Detached terminal cleanup was not confirmed.",
                        home.to_string_lossy().escape_debug()
                    )
                } else {
                    format!(
                        "{}: {}",
                        action.replace('_', " "),
                        home.to_string_lossy().escape_debug()
                    )
                },
            })
        }
        Operation::Restart(Restart { start, .. }) => {
            let end = Instant::now() + start.timeout.unwrap_or(Duration::from_secs(45));
            if !exists || !owned(home)? {
                return Err(Failure(
                    "DAEMON_NOT_RUNNING",
                    "The selected daemon is not running. Use pilsner daemon start.",
                ));
            }
            let _lock = lock(home)?;
            require_unmanaged(home)?;
            let ready = wait_ready(home, end, Listener::Local)
                .await?
                .ok_or(REPLACED)?;
            if ready.client.info["passwordManagedByEnv"] == true
                && !start.launch.options.has_password()
            {
                return Err(Failure(
                    "DAEMON_PASSWORD_REQUIRED",
                    "Set PILSNER_DAEMON_PASSWORD before restarting this daemon.",
                ));
            }
            check_launch(home, &start.launch)?;
            let (old, acknowledged) = stop_local(home, ready, key, end).await?;
            let (ready, _) =
                start_local(home, start.launch, end, Some(&old), Listener::Local).await?;
            let pid = ready.endpoint.pid;
            Ok(Report {
                view: json!({
                    "action":"restarted","target":home,"supervisorPid":null,
                    "previousWorkerPid":old.pid,"workerPid":pid,"acknowledged":acknowledged
                }),
                legacy: ready.snapshot,
                id: "restarted".into(),
                text: format!(
                    "Restarted worker {} -> {pid} at {}.",
                    old.pid,
                    home.to_string_lossy().escape_debug()
                ),
            })
        }
    }
}

fn start_report(home: &Path, ready: Ready, action: &str) -> Report {
    let Endpoint {
        pid,
        listen,
        log_path,
        ..
    } = ready.endpoint;
    Report {
        view: json!({"action":action,"home":home,"pid":pid,"listen":listen,"logPath":log_path}),
        legacy: ready.snapshot,
        id: pid.to_string(),
        text: format!(
            "{}: PID {pid}, listening on {listen}\nLogs: {}",
            if action == "started" {
                "Started"
            } else {
                "Already running"
            },
            log_display(log_path.as_deref())
        ),
    }
}

fn log_display(path: Option<&Path>) -> String {
    path.map(|path| path.to_string_lossy().escape_debug().to_string())
        .unwrap_or_else(|| "File logging is off".into())
}

async fn start_local(
    home: &Path,
    launch: Launch,
    end: Instant,
    previous: Option<&Endpoint>,
    listener: Listener,
) -> Outcome<(Ready, bool)> {
    start_local_with_replacement(home, launch, end, previous, listener, None).await
}

async fn start_local_with_replacement(
    home: &Path,
    launch: Launch,
    end: Instant,
    previous: Option<&Endpoint>,
    listener: Listener,
    update: Option<&pilsner_daemon::PendingDaemonUpdate>,
) -> Outcome<(Ready, bool)> {
    require_unmanaged(home)?;
    if let Some(ready) = wait_ready(home, end, listener).await? {
        return if previous.is_none() {
            Ok((ready, false))
        } else {
            Err(REPLACED)
        };
    }
    check_launch_listener(home, &launch, listener)?;
    if Instant::now() >= end {
        return Err(START_FAILED);
    }
    let executable = match update {
        Some(update) => update.executable.clone(),
        None => std::env::current_exe().map_err(|_| START_FAILED)?,
    };
    let mut command = Command::new(executable);
    command
        .arg("--home")
        .arg(home)
        .args(["daemon", "background-worker"]);
    if launch.options.has_password() {
        command.arg("--password-from-stdin").stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    for name in [
        "PILSNER_HOST",
        "PILSNER_AGENT_ID",
        "PILSNER_WORKSPACE_ID",
        "PILSNER_AGENT_SERVER_ID",
        "PILSNER_PASSWORD",
        "PILSNER_DAEMON_PASSWORD",
        "PASEO_PASSWORD",
    ] {
        command.env_remove(name);
    }
    if let Some(listen) = launch.listen {
        command.arg("--listen").arg(listen);
    }
    if let Some(web) = launch.web {
        command.arg("--web").arg(web);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x00000008 | 0x00000200);
    }
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| START_FAILED)?;
    if launch.options.has_password() {
        let pipe = child.stdin.take().ok_or(START_FAILED)?;
        launch
            .options
            .write_password(pipe)
            .map_err(|_| START_FAILED)?;
    }
    let pid = child.id();
    while Instant::now() < end {
        if child.try_wait().map_err(|_| START_FAILED)?.is_some() {
            return Err(START_FAILED);
        }
        if owned(home)?
            && let Some(ready) = probe(home, Some(pid), None, end, listener).await
        {
            if previous
                .is_some_and(|old| old.pid == pid || old.server_id != ready.endpoint.server_id)
            {
                return Err(REPLACED);
            }
            if update.is_some_and(|update| ready.snapshot["version"] != update.version) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(START_FAILED);
            }
            return Ok((ready, true));
        }
        pause(end).await;
    }
    // The child may still be recovering storage; do not kill it after a readiness timeout.
    Err(START_FAILED)
}

async fn wait_ready(home: &Path, end: Instant, listener: Listener) -> Outcome<Option<Ready>> {
    while owned(home)? {
        if Instant::now() >= end {
            return Err(NOT_READY);
        }
        if matches!(listener, Listener::Loopback)
            && let Ok(Some(record)) = endpoint(home)
            && record
                .listen
                .parse::<SocketAddr>()
                .is_ok_and(|addr| !addr.ip().is_loopback())
        {
            return Err(DESKTOP_LISTENER);
        }
        if let Some(ready) = probe(home, None, None, end, listener).await {
            return Ok(Some(ready));
        }
        pause(end).await;
    }
    Ok(None)
}

async fn stop_local(
    home: &Path,
    mut ready: Ready,
    key: Option<&str>,
    end: Instant,
) -> Outcome<(Endpoint, bool)> {
    if !owned(home)? || !matches_endpoint(home, &ready.endpoint) {
        return Err(REPLACED);
    }
    let acknowledgement = shutdown(&mut ready.client, key, end).await;
    // The daemon closes this request's connection on shutdown. A subsequent local
    // lock release proves ownership ended even if the acknowledgement was lost.
    drop(ready.client);
    loop {
        if !owned(home)? {
            return Ok((ready.endpoint, acknowledgement.is_ok()));
        }
        // The departing daemon removes its endpoint shortly before unlocking.
        if let Ok(Some(other)) = endpoint(home)
            && !same_endpoint(&other, &ready.endpoint)
        {
            return Err(REPLACED);
        }
        if Instant::now() >= end {
            return Err(STOP_FAILED);
        }
        pause(end).await;
    }
}

async fn stop_with_force(
    home: &Path,
    mut ready: Ready,
    end: Instant,
    kill_timeout: Duration,
) -> Outcome<bool> {
    if !owned(home)? || !matches_endpoint(home, &ready.endpoint) {
        return Err(REPLACED);
    }
    let target = (ready.client.info["features"]["pilsnerShutdownKeepTerminals"] == true)
        .then(|| force::Target::capture(home, &ready.endpoint));
    let acknowledged = shutdown(&mut ready.client, None, end).await.is_ok();
    drop(ready.client);
    loop {
        if !owned(home)? {
            return Ok(false);
        }
        if let Ok(Some(other)) = endpoint(home)
            && !same_endpoint(&other, &ready.endpoint)
        {
            return Err(REPLACED);
        }
        if Instant::now() >= end {
            break;
        }
        pause(end).await;
    }
    if !acknowledged {
        return Err(STOP_FAILED);
    }
    let target = target.ok_or(force::UNVERIFIED)??;
    if !matches_endpoint(home, &ready.endpoint) {
        return Err(force::UNVERIFIED);
    }
    target.kill(home, &ready.endpoint)?;
    let deadline = Instant::now() + kill_timeout;
    loop {
        if target.exited()? && !owned(home)? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Err(STOP_FAILED);
        }
        pause(deadline).await;
    }
}

async fn remote_stop(home: &Path, host: &str, key: Option<&str>, stop: Stop) -> Outcome<Report> {
    let end = Instant::now() + stop.timeout.unwrap_or(Duration::from_secs(15));
    // The SSH connector owns its deadline and reaps a failed startup.
    let mut client = if host.starts_with("ssh://") {
        crate::connect(home, Some(host))
            .await
            .map_err(|_| CONNECT_FAILED)?
    } else {
        timeout_at(end, crate::connect(home, Some(host)))
            .await
            .map_err(|_| CONNECT_FAILED)?
            .map_err(|_| CONNECT_FAILED)?
    };
    let result = shutdown(&mut client, key, end).await;
    let _ = client.close().await;
    result?;
    Ok(Report {
        view: json!({"action":"shutdown_requested","host":"Remote endpoint"}),
        legacy: json!({"stopping":true}),
        id: "shutdown_requested".into(),
        text: "Shutdown requested; remote process exit was not verified.".into(),
    })
}

async fn shutdown(client: &mut Client, key: Option<&str>, end: Instant) -> Outcome<()> {
    let result = timeout_at(end, async {
        match key {
            Some(key) => client.request_keyed("daemon.stop", json!({}), key).await,
            None => client.request("daemon.stop", json!({})).await,
        }
    })
    .await
    .map_err(|_| STOP_FAILED)?
    .map_err(|_| STOP_FAILED)?;
    if result["stopping"] == true {
        Ok(())
    } else {
        Err(STOP_FAILED)
    }
}

async fn pause(end: Instant) {
    sleep(POLL.min(end.saturating_duration_since(Instant::now()))).await;
}

async fn probe(
    home: &Path,
    child: Option<u32>,
    server: Option<&str>,
    end: Instant,
    listener: Listener,
) -> Option<Ready> {
    timeout_at(end.min(Instant::now() + PROBE), async {
        let ep = endpoint(home).ok().flatten()?;
        if ep.pid <= 1
            || ep.server_id.is_empty()
            || child.is_some_and(|pid| pid != ep.pid)
            || server.is_some_and(|expected| expected != ep.server_id)
        {
            return None;
        }
        let addr: SocketAddr = ep.listen.parse().ok()?;
        if matches!(listener, Listener::Loopback) && !addr.ip().is_loopback() {
            return None;
        }
        let socket = local_socket(addr)?;
        let token = credential(home).ok()?;
        if token.is_empty() {
            return None;
        }
        let mut client = Client::connect(&format!("ws://{socket}/ws"), Auth::Local(token))
            .await
            .ok()?;
        if client.info["serverId"] != ep.server_id {
            return None;
        }
        let status = client.request("status", json!({})).await.ok()?;
        if status["status"] != "running"
            || status["pid"] != ep.pid
            || status["serverId"] != ep.server_id
            || !status["version"].is_string()
            || !owned(home).ok()?
            || !matches_endpoint(home, &ep)
        {
            return None;
        }
        let snapshot = json!({
            "status":"running","pid":ep.pid,"serverId":ep.server_id,"version":status["version"],
        });
        Some(Ready {
            endpoint: ep,
            snapshot,
            client,
        })
    })
    .await
    .ok()
    .flatten()
}

fn local_socket(mut address: SocketAddr) -> Option<SocketAddr> {
    if address.ip().is_unspecified() {
        address.set_ip(if address.is_ipv4() {
            Ipv4Addr::LOCALHOST.into()
        } else {
            Ipv6Addr::LOCALHOST.into()
        });
    }
    address.ip().is_loopback().then_some(address)
}

fn matches_endpoint(home: &Path, wanted: &Endpoint) -> bool {
    endpoint(home).is_ok_and(|ep| ep.is_some_and(|ep| same_endpoint(&ep, wanted)))
}

fn same_endpoint(a: &Endpoint, b: &Endpoint) -> bool {
    a.pid == b.pid && a.server_id == b.server_id && a.listen == b.listen
}

const DESKTOP_LISTENER: Failure = Failure(
    "DAEMON_LOCAL_LISTENER_REQUIRED",
    "Desktop bridge requires a loopback listener.",
);

fn check_launch(home: &Path, start: &Launch) -> Outcome<()> {
    check_launch_listener(home, start, Listener::Local)
}

fn check_launch_listener(home: &Path, start: &Launch, listener: Listener) -> Outcome<()> {
    let (config, addr) = pilsner_daemon::Config::preflight_launch(
        home,
        start.listen.as_deref(),
        start.web.as_deref(),
        &start.options,
    )
    .map_err(|_| START_FAILED)?;
    if matches!(listener, Listener::Loopback) && !addr.ip().is_loopback() {
        return Err(DESKTOP_LISTENER);
    }
    if local_socket(addr).is_none() || (!addr.ip().is_loopback() && !config.allow_remote) {
        return Err(Failure(
            "DAEMON_LOCAL_LISTENER_REQUIRED",
            "Background lifecycle control needs a loopback or permitted wildcard listener.",
        ));
    }
    Ok(())
}

pub(super) fn check_home(home: &Path) -> Result<bool> {
    ensure!(home.is_absolute() && home.parent().is_some() && !home.ends_with(".paseo"));
    let mut prefix = PathBuf::new();
    for part in home.components() {
        ensure!(!matches!(part, Component::ParentDir), "invalid home path");
        prefix.push(part);
        if let Some(meta) = metadata(&prefix)? {
            ensure!(meta.is_dir());
            if prefix == home {
                private_dir(&meta)?;
            }
        } else {
            return Ok(false);
        }
    }
    for child in [
        "data",
        "runtime",
        "identities",
        "worktrees",
        "logs",
        "backups",
        "cache",
        "models",
    ] {
        if let Some(meta) = metadata(&home.join(child))? {
            ensure!(meta.is_dir());
            private_dir(&meta)?;
        }
    }
    for file in [
        "config.json",
        "runtime/host.lock",
        "runtime/lifecycle.lock",
        "runtime/local-credential",
        "runtime/endpoint.json",
    ] {
        check_file(&home.join(file))?;
    }
    Ok(true)
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    ensure!(!meta.is_symlink());
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "unexpected reparse point"
        );
    }
    Ok(Some(meta))
}

fn private_dir(meta: &Metadata) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "Pilsner home and runtime directories must be private (0700)"
        );
    }
    #[cfg(not(unix))]
    let _ = meta;
    Ok(())
}

fn check_file(path: &Path) -> Result<()> {
    if let Some(meta) = metadata(path)? {
        ensure!(meta.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(meta.nlink() == 1);
        }
    }
    Ok(())
}

fn lock(home: &Path) -> Outcome<File> {
    let path = home.join("runtime/lifecycle.lock");
    check_file(&path).map_err(|_| UNSAFE)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    private_file(&mut options);
    let lock = options.open(path).map_err(|_| UNSAFE)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(Failure(
            "DAEMON_LIFECYCLE_BUSY",
            "Another lifecycle command is managing this Pilsner home.",
        )),
        Err(TryLockError::Error(_)) => Err(UNSAFE),
    }
}

fn private_file(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = options;
}

#[cfg(unix)]
fn runtime(home: &Path) -> Result<Option<pilsner_daemon::config_home::Runtime>> {
    match pilsner_daemon::config_home::Home::open(home)? {
        Some(home) => home.runtime(),
        None => Ok(None),
    }
}

fn endpoint(home: &Path) -> Result<Option<Endpoint>> {
    #[cfg(unix)]
    return match runtime(home)? {
        Some(runtime) => runtime.endpoint(),
        None => Ok(None),
    };
    #[cfg(not(unix))]
    bounded_runtime(home, "endpoint.json")?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into))
        .transpose()
}

fn credential(home: &Path) -> Result<String> {
    #[cfg(unix)]
    return runtime(home)?.context("missing runtime")?.credential();
    #[cfg(not(unix))]
    Ok(String::from_utf8(
        bounded_runtime(home, "local-credential")?.context("missing credential")?,
    )?)
}

fn owned(home: &Path) -> Outcome<bool> {
    fn held(home: &Path) -> Result<bool> {
        #[cfg(unix)]
        return match runtime(home)? {
            Some(runtime) => runtime.is_owned(),
            None => Ok(false),
        };
        #[cfg(not(unix))]
        {
            let path = home.join("runtime/host.lock");
            check_file(&path)?;
            let file = match File::open(path) {
                Ok(file) => file,
                Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
                Err(err) => return Err(err.into()),
            };
            match file.try_lock_shared() {
                Ok(()) => Ok(false),
                Err(TryLockError::WouldBlock) => Ok(true),
                Err(TryLockError::Error(err)) => Err(err.into()),
            }
        }
    }
    held(home).map_err(|_| UNSAFE)
}

#[cfg(not(unix))]
fn bounded_runtime(home: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    use std::io::Read;
    let path = home.join("runtime").join(name);
    check_file(&path)?;
    let mut bytes = Vec::new();
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    file.take(8193).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 8192);
    Ok(Some(bytes))
}
