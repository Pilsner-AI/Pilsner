//! Pilsner host supervisor and command line client.
mod agent_attach;
mod agent_delete;
mod agent_import;
mod agent_inspect;
mod agent_lifecycle;
mod agent_list;
mod agent_logs;
mod agent_mode;
mod agent_open;
mod agent_reload;
mod agent_run;
mod agent_send;
mod agent_update;
mod daemon_config;
mod daemon_lifecycle;
mod daemon_pair;
mod daemon_password;
mod daemon_reload;
mod daemon_status;
mod daemon_tailscale;
mod desktop_bridge;
mod directory;
mod hooks;
mod hub;
mod launch_scope;
mod license;
mod links;
mod output;
mod permit;
mod project;
mod project_clone;
mod prompt_input;
mod provider_views;
mod release_update;
mod rpc_input;
mod run_schema;
mod schedule;
mod script;
mod usage;
mod wait;
use agent_run::Run;
use prompt_input::PromptInput;
mod ssh;
mod stream;
mod terminal;
mod workspace_open;
mod workspace_setup;
mod workspace_view;
mod worktree;
use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{init_home, read_endpoint};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Parser)]
#[command(
    name = "pilsner",
    version,
    about = "Pilsner\u{2122}: develop with coding agents across your machines",
    after_long_help = "Pilsner is a trademark of MCP Capital LLC."
)]
struct Cli {
    #[arg(long, global = true, env = "PILSNER_HOME")]
    home: Option<PathBuf>,
    #[arg(
        id = "remote_endpoint",
        long = "host",
        global = true,
        env = "PILSNER_HOST"
    )]
    host: Option<String>,
    #[arg(long, global = true)]
    json: bool,
    /// Output format for supported views and actions.
    #[arg(
        short = 'o',
        long = "format",
        visible_alias = "output",
        global = true,
        value_enum
    )]
    output_format: Option<output::Output>,
    /// Print only IDs for commands that support structured output.
    #[arg(short = 'q', long, global = true)]
    quiet: bool,
    #[arg(long, global = true)]
    key: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    #[command(name = "ssh-stdio", hide = true)]
    SshStdio,
    #[command(subcommand)]
    Host(links::HostCommand),
    /// List projects, deploy workflows, and start runs on a self-hosted Hub.
    Hub(hub::Options),
    /// Record a provider hook's activity in the current Pilsner terminal.
    Hooks {
        /// Hook source (Claude, Codex, or OpenCode).
        agent: String,
        /// Provider hook event name.
        event: String,
    },
    /// Import a provider session or inspect and import a Paseo snapshot.
    Import(agent_import::TopLevel),
    /// Check or stage an authenticated Linux update without touching a running installation.
    Update(release_update::Options),
    /// Set up a private local Pilsner home and start its daemon.
    Onboard(daemon_lifecycle::onboard::Options),
    #[command(subcommand)]
    Daemon(Daemon),
    #[command(subcommand)]
    Project(project::Project),
    /// Clone and register a GitHub project on the selected host.
    Clone(project_clone::Options),
    #[command(subcommand)]
    Workspace(Workspace),
    /// Manage isolated Git checkouts on the selected host.
    #[command(subcommand)]
    Worktree(worktree::Command),
    #[command(subcommand)]
    Agent(Agent),
    #[command(subcommand)]
    Terminal(terminal::Terminal),
    #[command(subcommand)]
    Queue(Queue),
    #[command(subcommand)]
    Provider(Provider),
    /// Show account usage reports.
    Usage(usage::Usage),
    /// List, start or stop scripts configured in a workspace.
    #[command(subcommand)]
    Script(script::Script),
    /// Manage recurring agent schedules on the selected host.
    #[command(subcommand)]
    Schedule(schedule::Schedule),
    /// Manage recurring prompts for the current Pilsner agent.
    #[command(subcommand)]
    Heartbeat(schedule::heartbeat::Heartbeat),
    /// Search workspace content, paths or agent conversations using the host index.
    Search {
        workspace: String,
        query: String,
        #[arg(long, default_value="files", value_parser=["files","paths","conversations"])]
        scope: String,
        #[arg(long, default_value_t=25, value_parser=clap::value_parser!(u16).range(1..=100))]
        limit: u16,
    },
    /// Review and decide pending requests visible to this local session.
    #[command(subcommand)]
    Permit(permit::Permit),
    /// Inspect and decide one-time requests from a running provider.
    #[command(subcommand)]
    Permission(Permission),
    Run(Box<Run>),
    /// List agents in the host directory.
    Ls(agent_list::List),
    #[command(hide = true)]
    List {
        #[arg(long)]
        archived: bool,
    },
    /// Observe an agent's output until it settles or the view is interrupted.
    Attach {
        id: String,
    },
    /// Remove an agent's parent link on a compatible host.
    Detach {
        id: String,
    },
    Send(agent_send::SendPrompt),
    Stop(agent_lifecycle::Stop),
    Logs(agent_logs::Logs),
    Wait(wait::Wait),
    /// Execute a host operation with JSON parameters.
    Rpc {
        action: String,
        /// JSON parameters, or - to read up to 8 MiB of JSON from stdin.
        #[arg(default_value = "{}")]
        params: String,
    },
    /// Run a workspace-scoped Git, file, script, service or worktree operation.
    Exec {
        workspace: String,
        action: String,
        #[arg(default_value = "{}")]
        params: String,
    },
    /// Check or import an Enterprise license for this Pilsner installation.
    License(license::Options),
}

#[derive(Subcommand)]
enum Daemon {
    /// Save a verified local database snapshot, including committed WAL data.
    Backup,
    /// Restore a database snapshot into an empty local data directory.
    Restore {
        snapshot: PathBuf,
    },
    #[command(alias = "foreground")]
    Run {
        #[command(flatten)]
        launch: daemon_lifecycle::Launch,
        /// Run with an operator-controlled managed deployment file.
        #[arg(long, value_name = "PATH")]
        managed_deployment: Option<PathBuf>,
    },
    #[command(hide = true)]
    BackgroundWorker {
        #[command(flatten)]
        launch: daemon_lifecycle::Launch,
        #[arg(long)]
        password_from_stdin: bool,
    },
    #[command(hide = true)]
    DesktopBridge(desktop_bridge::Options),
    /// Start the local daemon and wait until it is ready.
    Start(daemon_lifecycle::Start),
    /// Request graceful daemon shutdown.
    Stop(daemon_lifecycle::Stop),
    /// Stop and start the local daemon.
    Restart(daemon_lifecycle::Restart),
    Status,
    /// Report or change the direct Tailscale listener.
    #[command(subcommand)]
    Tailscale(daemon_tailscale::Action),
    /// Show aggregate queue, recovery, storage and process statistics.
    Diagnostics,
    /// Inspect local uploads while stopped. Client-only drafts are outside this scan.
    Uploads {
        /// Only include unreferenced files older than this many days.
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=36500))]
        older_than_days: u32,
        /// Permanently remove eligible uploads after checking history and local backups.
        #[arg(long)]
        prune: bool,
    },
    /// Print a one-time Pilsner invitation; add it on the other device with host add - --name DEVICE.
    Pair(daemon_pair::Options),
    /// Set the local daemon password using a hidden terminal prompt.
    SetPassword {
        /// Remove an owner-managed password from a local-only daemon.
        #[arg(long)]
        remove: bool,
    },
    Reload,
    /// Read or edit the selected local home's persisted configuration.
    #[command(subcommand)]
    Config(daemon_config::Operation),
}
#[derive(Subcommand)]
enum Workspace {
    /// Open a registered workspace in Pilsner Desktop.
    Open(workspace_open::Open),
    /// List active workspaces in bounded pages.
    Ls {
        /// Include workspaces hidden in the background.
        #[arg(long, conflicts_with = "archived")]
        background: bool,
        /// Return the original raw archived-only list.
        #[arg(long, conflicts_with_all = ["quiet", "output_format"])]
        archived: bool,
    },
    /// Return raw workspace records for scripts.
    List {
        #[arg(long)]
        archived: bool,
    },
    /// Allow this workspace's setup scripts and start setup if needed.
    Setup {
        #[arg(value_name = "WORKSPACE_ID")]
        id: String,
    },
    /// Register a local directory or create an isolated Git checkout.
    Create(Box<workspace_view::Create>),
    Inspect {
        id: String,
    },
    /// Set a display title, or reset to the branch or directory name.
    Rename {
        id: String,
        #[arg(required_unless_present = "reset", conflicts_with = "reset")]
        title: Option<String>,
        #[arg(long)]
        reset: bool,
    },
    /// Pin the workspace in the sidebar.
    Pin {
        id: String,
    },
    /// Remove the sidebar pin.
    Unpin {
        id: String,
    },
    /// Archive an idle workspace while keeping its checkout.
    Archive(workspace_view::Archive),
    Restore {
        id: String,
    },
}
#[derive(Args)]
struct CodexOptions {
    /// Request Codex planning mode or explicitly return to normal collaboration.
    #[arg(long,action=clap::ArgAction::Set)]
    plan_mode: Option<bool>,
    /// Select an advertised Codex service tier, or default for normal speed.
    #[arg(long)]
    service_tier: Option<String>,
}

impl CodexOptions {
    fn patch(&self) -> Value {
        let mut options = json!({});
        if let Some(plan) = self.plan_mode {
            options["plan_mode"] = json!(plan);
        }
        if let Some(tier) = &self.service_tier {
            options["service_tier"] = json!(tier);
        }
        options
    }
}

#[derive(Subcommand)]
enum Agent {
    /// Return the legacy raw agent list.
    List {
        #[arg(long)]
        archived: bool,
    },
    /// List agents in the host directory.
    Ls(agent_list::List),
    Run(Box<Run>),
    /// Import an existing provider session as a Pilsner agent.
    Import(agent_import::Options),
    /// Find saved Codex or OpenCode sessions in a registered checkout.
    Sessions(agent_import::Sessions),
    /// List or change an agent's mode.
    Mode(agent_mode::Mode),
    /// Update an agent's name, labels, or thinking option.
    Update(agent_update::Update),
    /// Change an idle agent's provider settings together.
    Configure {
        id: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long)]
        thinking: Option<String>,
        #[command(flatten)]
        options: CodexOptions,
        /// Remove all saved Codex speed and collaboration overrides.
        #[arg(long,conflicts_with_all=["plan_mode","service_tier"])]
        clear_options: bool,
    },
    /// Rewind a saved conversation using the provider's supported mode.
    #[command(subcommand)]
    Rewind(Rewind),
    /// Show detailed information about an agent.
    Inspect(agent_inspect::Inspect),
    /// Open an existing agent in Pilsner Desktop.
    Open(agent_open::Open),
    Stop(agent_lifecycle::Stop),
    Archive(agent_lifecycle::Archive),
    /// Permanently delete an inactive agent or preview bulk deletion.
    Delete(agent_delete::Delete),
    /// Reload an agent by restarting its underlying process.
    Reload {
        /// Agent ID, unique prefix, or name.
        #[arg(value_name = "ID-OR-NAME")]
        id: String,
    },
    Restore {
        id: String,
    },
    Send(agent_send::SendPrompt),
    Logs(agent_logs::Logs),
    Wait(wait::Wait),
    /// Observe an agent's output until it settles or the view is interrupted.
    Attach {
        id: String,
    },
    /// Remove an agent's parent link on a compatible host.
    Detach {
        id: String,
    },
}
#[derive(Subcommand)]
enum Rewind {
    /// Retire the user prompt at this log sequence and all subsequent turns.
    From {
        id: String,
        #[arg(value_parser=clap::value_parser!(i64).range(1..))]
        sequence: i64,
        /// Use both only to restore files and conversation with OpenCode.
        #[arg(long, default_value = "conversation", value_parser = ["conversation", "both"])]
        mode: String,
    },
    /// Inspect an unconfirmed native fork after an interruption.
    Status { id: String },
    /// Verify the original native thread and release its hold.
    KeepOriginal { id: String, request_id: String },
}
#[derive(Subcommand)]
enum Permission {
    List {
        agent: String,
    },
    Resolve {
        agent: String,
        request: String,
        #[arg(value_parser=["allow-once","deny","cancel"])]
        choice: String,
    },
}
#[derive(Subcommand)]
enum Provider {
    /// Show explicitly configured host quotas or the reports of a single agent.
    Usage {
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        report: Vec<String>,
    },
    /// Show the raw provider snapshot including cached models.
    List {
        #[arg(long)]
        workspace: Option<String>,
    },
    /// List provider availability and modes.
    Ls {
        #[arg(long)]
        workspace: Option<String>,
    },
    /// List the models offered by a provider.
    Models {
        provider: String,
        #[arg(long)]
        thinking: bool,
    },
    /// Explain a provider's availability without starting it.
    Diagnostic { provider: String },
    /// Re-query selected provider model catalogs; omit names to refresh all enabled probes.
    Refresh {
        #[arg(long)]
        workspace: Option<String>,
        providers: Vec<String>,
    },
}
#[derive(Subcommand)]
enum Queue {
    #[command(alias = "ls")]
    List {
        id: String,
    },
    Edit {
        id: String,
        message: String,
        prompt: String,
    },
    Remove {
        id: String,
        message: String,
    },
    Promote {
        id: String,
        message: String,
        #[arg(long,default_value="steer",value_parser=["steer","interrupt"])]
        active_turn_behavior: String,
    },
}

async fn connect(home: &Path, host: Option<&str>) -> Result<Client> {
    if let Some(uri) = host.filter(|s| s.starts_with("ssh://")) {
        return ssh::connect(uri).await;
    }
    if let Some(host) = host {
        let url = if host.starts_with("ws://") || host.starts_with("wss://") {
            host.to_owned()
        } else {
            format!("ws://{host}/ws")
        };
        let pass = std::env::var("PILSNER_PASSWORD")
            .context("remote connection requires PILSNER_PASSWORD")?;
        return Client::connect(&url, Auth::Password(pass)).await;
    }
    connect_local(home, false).await
}

async fn connect_local(home: &Path, loopback_only: bool) -> Result<Client> {
    let ep = read_endpoint(home)?;
    let mut addr: std::net::SocketAddr = ep.listen.parse()?;
    if addr.ip().is_unspecified() {
        if addr.is_ipv4() {
            addr.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
        } else {
            addr.set_ip(std::net::Ipv6Addr::LOCALHOST.into());
        }
    }
    ensure!(
        !loopback_only || addr.ip().is_loopback(),
        "agent deletion requires a loopback daemon endpoint"
    );
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let client = Client::connect(&format!("ws://{addr}/ws"), Auth::Local(token)).await?;
    ensure!(
        client.info["serverId"] == ep.server_id,
        "daemon home changed while connecting"
    );
    Ok(client)
}
fn print_result(value: &Value, compact: bool) {
    if compact {
        println!("{value}");
    } else if let Some(text) = value.get("text").and_then(Value::as_str) {
        println!("{text}");
    } else {
        println!("{value:#}");
    }
}

fn path_arg(path: Option<PathBuf>, remote: bool) -> Result<String> {
    let path = match path {
        Some(p) if remote => p,
        Some(p) => std::path::absolute(p)?,
        None => {
            ensure!(!remote, "specify the directory on the remote host");
            std::env::current_dir()?
        }
    };
    path.into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid path encoding"))
}
impl Cli {
    fn output(&self) -> output::Output {
        if self.json {
            output::Output::Json
        } else {
            self.output_format.unwrap_or_default()
        }
    }
}

async fn execute(mut cli: Cli) -> Result<()> {
    if let Some(Command::Update(options)) = &cli.command {
        ensure!(
            cli.host.is_none(),
            "Update runs only on the local installation"
        );
        ensure!(
            !cli.quiet && cli.output_format.is_none(),
            "Update supports --json"
        );
        print_result(&release_update::execute(options).await?, cli.json);
        return Ok(());
    }
    if let Some(Command::Hooks { agent, event }) = &cli.command {
        hooks::execute(agent, event).await;
        return Ok(());
    }
    let home = std::path::absolute(
        cli.home
            .take()
            .or_else(|| std::env::home_dir().map(|p| p.join(".pilsner")))
            .context("specify --home")?,
    )?;
    let remote = cli.host.is_some();
    let mut command = cli.command.take().unwrap_or(Command::Daemon(Daemon::Start(
        daemon_lifecycle::Start::default(),
    )));
    ensure!(
        matches!(
            &command,
            Command::Onboard(_)
                | Command::Project(_)
                | Command::Clone(_)
                | Command::Hub(_)
                | Command::Worktree(_)
                | Command::Workspace(
                    Workspace::Ls { .. }
                        | Workspace::Create(_)
                        | Workspace::Archive(_)
                        | Workspace::Setup { .. }
                        | Workspace::Open(_)
                )
                | Command::Terminal(_)
                | Command::Daemon(
                    Daemon::Status
                        | Daemon::Config(_)
                        | Daemon::Pair(_)
                        | Daemon::Tailscale(_)
                        | Daemon::SetPassword { .. }
                        | Daemon::Uploads { .. }
                        | Daemon::Reload
                        | Daemon::Start(_)
                        | Daemon::Stop(_)
                        | Daemon::Restart(_)
                )
                | Command::Usage(_)
                | Command::Ls(_)
                | Command::Run(_)
                | Command::Stop(_)
                | Command::Logs(_)
                | Command::Send(_)
                | Command::Wait(_)
                | Command::Detach { .. }
                | Command::Agent(
                    Agent::Ls(_)
                        | Agent::Run(_)
                        | Agent::Import(_)
                        | Agent::Sessions(_)
                        | Agent::Inspect(_)
                        | Agent::Open(_)
                        | Agent::Update(_)
                        | Agent::Stop(_)
                        | Agent::Archive(_)
                        | Agent::Delete(_)
                        | Agent::Reload { .. }
                        | Agent::Logs(_)
                        | Agent::Send(_)
                        | Agent::Wait(_)
                        | Agent::Detach { .. }
                )
        ) || matches!(&command, Command::Import(options) if options.is_session())
            || (!cli.quiet && cli.output_format.is_none()),
        "--format and --quiet require a supported view or action"
    );
    let lifecycle_format = agent_lifecycle::Format {
        output: cli.output(),
        quiet: cli.quiet,
        raw_json: cli.json && cli.output_format.is_none(),
    };
    match command {
        Command::Onboard(options) => {
            return daemon_lifecycle::onboard::execute(
                &home,
                remote,
                cli.key.is_some(),
                options,
                lifecycle_format,
            )
            .await;
        }
        Command::Hub(options) => {
            ensure!(cli.key.is_none(), "use --delivery-key for a Hub run");
            ensure!(
                !remote || !options.uses_local_worker(),
                "Hub worker registration uses a local --home; remote --host is not supported"
            );
            return hub::execute(&home, options, cli.output(), cli.quiet).await;
        }
        Command::Daemon(Daemon::DesktopBridge(options)) => {
            ensure!(
                !cli.json && cli.key.is_none(),
                "Desktop bridge uses its own protocol"
            );
            return desktop_bridge::execute(&home, cli.host.as_deref(), options).await;
        }
        Command::Workspace(Workspace::Setup { id }) => {
            return workspace_setup::execute(
                &home,
                cli.host.as_deref(),
                &id,
                cli.key.is_some(),
                cli.output(),
                cli.quiet,
            )
            .await;
        }
        Command::Daemon(Daemon::Pair(options)) => {
            return daemon_pair::execute(&home, options, remote, cli.key.is_some(), cli.output())
                .await;
        }
        Command::Daemon(Daemon::Tailscale(action)) => {
            return daemon_tailscale::execute(&home, &cli, action).await;
        }
        Command::Daemon(Daemon::SetPassword { remove }) => {
            return daemon_password::execute(&home, &cli, remove).await;
        }
        Command::Daemon(Daemon::Uploads {
            older_than_days,
            prune,
        }) => {
            return daemon_lifecycle::uploads(&home, &cli, older_than_days, prune);
        }
        Command::Daemon(Daemon::Config(op)) => {
            return daemon_config::execute(&home, remote, op, cli.output(), cli.quiet).await;
        }
        Command::Daemon(Daemon::Reload) => {
            return daemon_reload::execute(
                &home,
                cli.host.as_deref(),
                cli.key.as_deref(),
                lifecycle_format,
            )
            .await;
        }
        Command::Daemon(Daemon::Status)
            if !cli.json || cli.output_format.is_some() || cli.quiet =>
        {
            return daemon_status::execute(&home, cli.host.as_deref(), cli.output(), cli.quiet)
                .await;
        }
        Command::Attach { id } | Command::Agent(Agent::Attach { id }) => {
            return agent_attach::attach(&home, cli.host.as_deref(), &id, cli.json).await;
        }
        Command::Detach { id } | Command::Agent(Agent::Detach { id }) => {
            return agent_attach::detach(&home, cli.host.as_deref(), &id, cli.output(), cli.quiet)
                .await;
        }
        Command::Wait(op) | Command::Agent(Agent::Wait(op)) => {
            return wait::execute(
                &home,
                cli.host.as_deref(),
                op,
                cli.output(),
                cli.quiet,
                cli.json && cli.output_format.is_none(),
            )
            .await;
        }
        Command::Logs(op) | Command::Agent(Agent::Logs(op)) => {
            return agent_logs::execute(
                &home,
                cli.host.as_deref(),
                op,
                agent_logs::Format {
                    output: cli.output(),
                    quiet: cli.quiet,
                    raw_json: cli.json && cli.output_format.is_none(),
                },
            )
            .await;
        }
        Command::Stop(op) | Command::Agent(Agent::Stop(op)) => {
            return agent_lifecycle::execute(
                &home,
                cli.host.as_deref(),
                agent_lifecycle::Command::Stop(op),
                lifecycle_format,
                cli.key.as_deref(),
            )
            .await;
        }
        Command::Agent(Agent::Archive(op)) => {
            return agent_lifecycle::execute(
                &home,
                cli.host.as_deref(),
                agent_lifecycle::Command::Archive(op),
                lifecycle_format,
                cli.key.as_deref(),
            )
            .await;
        }
        Command::Agent(Agent::Delete(options)) => {
            return agent_delete::command(&home, &cli, options).await;
        }
        Command::Agent(Agent::Reload { id }) => {
            return agent_reload::execute(
                &home,
                cli.host.as_deref(),
                &id,
                lifecycle_format,
                cli.key.as_deref(),
            )
            .await;
        }
        Command::Agent(Agent::Open(options)) => {
            return agent_open::execute(
                &home,
                cli.host.as_deref(),
                options,
                cli.output(),
                cli.quiet,
            )
            .await;
        }
        Command::Agent(Agent::Inspect(options)) => {
            return agent_inspect::execute(
                &home,
                cli.host.as_deref(),
                options,
                agent_inspect::Format {
                    output: cli.output(),
                    quiet: cli.quiet,
                    raw_json: cli.json && cli.output_format.is_none(),
                },
                cli.key.as_deref(),
            )
            .await;
        }
        Command::Workspace(Workspace::Open(options)) => {
            return workspace_open::execute(
                &home,
                cli.host.as_deref(),
                options,
                false,
                cli.output(),
                cli.quiet,
            )
            .await;
        }
        Command::Project(project::Project::Open(options)) => {
            return workspace_open::execute(
                &home,
                cli.host.as_deref(),
                options,
                true,
                cli.output(),
                cli.quiet,
            )
            .await;
        }
        Command::Clone(options) => {
            let output = cli.output();
            return project_clone::execute(
                &home,
                cli.host.as_deref(),
                options,
                cli.key,
                output,
                cli.quiet,
            )
            .await;
        }
        Command::Project(op) => {
            let output = cli.output();
            return project::execute(
                &home,
                cli.host.as_deref(),
                op,
                cli.key,
                output,
                cli.quiet,
                cli.json && cli.output_format.is_none(),
            )
            .await;
        }
        Command::Ls(options) | Command::Agent(Agent::Ls(options)) if !options.archived => {
            return agent_list::execute(
                &home,
                cli.host.as_deref(),
                options,
                cli.output(),
                cli.quiet,
            )
            .await;
        }
        Command::Usage(options) => {
            return usage::execute(&home, cli.host.as_deref(), options, cli.output(), cli.quiet)
                .await;
        }
        Command::Daemon(Daemon::Backup) => {
            ensure!(!remote, "database backup is local-only");
            print_result(&pilsner_daemon::backup_database(&home)?, cli.json);
            return Ok(());
        }
        Command::Daemon(Daemon::Restore { snapshot }) => {
            ensure!(!remote, "database restore is local-only");
            print_result(
                &pilsner_daemon::restore_database(&home, &snapshot)?,
                cli.json,
            );
            return Ok(());
        }
        Command::SshStdio => {
            ensure!(!remote, "SSH stdio is local-only");
            return ssh::serve(&home).await;
        }
        Command::Host(op) => {
            ensure!(
                !remote,
                "use the stored host ID rather than --host for link commands"
            );
            print_result(&links::execute(&home, op).await?, cli.json);
            return Ok(());
        }
        Command::Daemon(Daemon::Run {
            launch,
            managed_deployment,
        }) => {
            return daemon_lifecycle::foreground(
                home,
                cli.host.as_deref(),
                cli.key.is_some(),
                launch,
                managed_deployment,
            )
            .await;
        }
        Command::Daemon(Daemon::BackgroundWorker { launch, .. }) => {
            return daemon_lifecycle::worker(home, cli.host.as_deref(), launch, true).await;
        }
        Command::Daemon(Daemon::Start(start)) => {
            return daemon_lifecycle::execute(
                &home,
                cli.host.as_deref(),
                cli.key.as_deref(),
                daemon_lifecycle::Operation::Start(start),
                lifecycle_format,
            )
            .await;
        }
        Command::Daemon(Daemon::Stop(stop)) => {
            return daemon_lifecycle::execute(
                &home,
                cli.host.as_deref(),
                cli.key.as_deref(),
                daemon_lifecycle::Operation::Stop(stop),
                lifecycle_format,
            )
            .await;
        }
        Command::Daemon(Daemon::Restart(restart)) => {
            return daemon_lifecycle::execute(
                &home,
                cli.host.as_deref(),
                cli.key.as_deref(),
                daemon_lifecycle::Operation::Restart(restart),
                lifecycle_format,
            )
            .await;
        }
        Command::Agent(Agent::Import(options)) => {
            return agent_import::execute(&home, options, &cli).await;
        }
        Command::Agent(Agent::Sessions(options)) => {
            return agent_import::list(&home, options, &cli).await;
        }
        Command::Import(options) => {
            let agent_import::Snapshot {
                source,
                dry_run,
                report,
                configuration,
                rollback,
            } = match options.resolve(cli.output())? {
                agent_import::Mode::Session(options) => {
                    return agent_import::execute(&home, options, &cli).await;
                }
                agent_import::Mode::Snapshot(snapshot) => snapshot,
            };
            use fs2::FileExt;
            ensure!(!remote, "import is a local operation");
            let path = home.join("data/pilsner.db");
            if configuration {
                print_result(&pilsner_migration::configuration(&path)?, cli.json);
                return Ok(());
            }
            if report {
                print_result(&pilsner_migration::report(&path)?, cli.json);
                return Ok(());
            }
            if dry_run {
                let temp = tempfile::tempdir()?;
                let source_home = source
                    .or_else(|| std::env::home_dir().map(|p| p.join(".paseo")))
                    .context("specify --source")?;
                let result = pilsner_migration::migrate(&pilsner_migration::MigrationOptions {
                    source_home,
                    destination: temp.path().join("preview.db"),
                    dry_run: true,
                })?;
                print_result(&json!(result), cli.json);
                return Ok(());
            }
            init_home(&home)?;
            let lock = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(home.join("runtime/host.lock"))?;
            lock.try_lock_exclusive()
                .context("stop the Pilsner daemon before importing or restoring")?;
            let result = if rollback {
                json!({"parked":pilsner_migration::rollback(&path)?})
            } else {
                let source_home = source
                    .or_else(|| std::env::home_dir().map(|p| p.join(".paseo")))
                    .context("specify --source")?;
                json!(pilsner_migration::migrate(
                    &pilsner_migration::MigrationOptions {
                        source_home,
                        destination: path,
                        dry_run: false
                    }
                )?)
            };
            print_result(&result, cli.json);
            return Ok(());
        }
        Command::License(options) => {
            ensure!(
                !remote && cli.key.is_none(),
                "Licensing applies only to the selected local Pilsner installation"
            );
            return license::execute(&home, options, cli.json).await;
        }
        _ => {}
    }

    command = match command {
        Command::Run(r) => Command::Agent(Agent::Run(r)),
        Command::List { archived } => Command::Agent(Agent::List { archived }),
        Command::Ls(_) | Command::Agent(Agent::Ls(_)) => {
            Command::Agent(Agent::List { archived: true })
        }
        Command::Send(send) => Command::Agent(Agent::Send(send)),
        cmd => cmd,
    };
    match &command {
        Command::Rpc { action, params } if action == "agent.delete" => {
            ensure!(
                params != "-",
                "Agent delete does not read arguments from stdin"
            );
            let args: Value = serde_json::from_str(params)?;
            let id = agent_delete::rpc_selector(&args)?;
            return agent_delete::execute(&home, &cli, id).await;
        }
        Command::Exec { action, .. } if action == "agent.delete" => {
            anyhow::bail!("Use agent delete directly as the local owner");
        }
        Command::Rpc { action, .. } if action == "project.delete" => {
            project::require_delete_owner(remote)?;
        }
        Command::Exec { action, .. } if action == "project.delete" => {
            anyhow::bail!("Use project delete directly as the local owner");
        }
        Command::Rpc { action, params }
            if matches!(action.as_str(), "agent.import" | "agent.sessions") =>
        {
            agent_import::require_owner(&cli)?;
            ensure!(
                params != "-",
                "Native session commands do not read arguments from stdin"
            );
        }
        Command::Exec { action, .. }
            if matches!(action.as_str(), "agent.import" | "agent.sessions") =>
        {
            anyhow::bail!("Use native session commands directly as the local owner");
        }
        _ => {}
    }
    let stdin_rpc = match &command {
        Command::Rpc { params, .. } if params == "-" => {
            Some(rpc_input::read(std::io::stdin().lock())?)
        }
        _ => None,
    };
    let mut client = connect(&home, cli.host.as_deref()).await.map_err(|error| {
        if matches!(&command, Command::Terminal(_)) {
            terminal::render_error(error, cli.output(), "DAEMON_NOT_RUNNING")
        } else if matches!(
            &command,
            Command::Worktree(_) | Command::Workspace(Workspace::Archive(_))
        ) {
            worktree::render_error(error, cli.output(), "DAEMON_NOT_RUNNING")
        } else {
            error
        }
    })?;
    let close = cli
        .host
        .as_deref()
        .is_some_and(|uri| uri.starts_with("ssh://"));
    let result = connected(&mut client, cli, &home, command, stdin_rpc).await;
    // Reap the SSH child even on local validation errors or a rejected RPC.
    // Keep the original command error if shutdown also failed.
    if close {
        return result.and(client.close().await);
    }
    result
}

async fn connected(
    client: &mut Client,
    cli: Cli,
    home: &Path,
    command: Command,
    stdin_rpc: Option<Value>,
) -> Result<()> {
    let remote = cli.host.is_some();
    let private_rpc = stdin_rpc.is_some();
    let (action, args) = match command {
        Command::Worktree(op) => {
            return worktree::execute(client, op, remote, cli.output(), cli.quiet, cli.key).await;
        }
        Command::Script(op) => {
            return script::execute(client, op, remote, cli.key, cli.json).await;
        }
        Command::Schedule(op) => {
            return schedule::execute(client, op, remote, cli.key, cli.json).await;
        }
        Command::Heartbeat(op) => {
            return schedule::heartbeat::execute(client, op, cli.key, cli.json).await;
        }
        Command::Daemon(Daemon::Status) => ("status", json!({})),
        Command::Daemon(Daemon::Diagnostics) => ("daemon.diagnostics", json!({})),
        Command::Workspace(w) => match w {
            Workspace::Setup { .. } | Workspace::Open(_) => unreachable!(),
            Workspace::Ls {
                background,
                archived: false,
            } => {
                return workspace_view::list(client, background, remote, cli.output(), cli.quiet)
                    .await;
            }
            Workspace::List { archived } | Workspace::Ls { archived, .. } => {
                ("workspace.list", json!({"archived":archived}))
            }
            Workspace::Create(options) => {
                return options.execute(client, &cli).await;
            }
            Workspace::Inspect { id } => ("workspace.get", json!({"id":id})),
            Workspace::Rename { id, title, reset } => {
                ensure!(
                    reset || title.as_deref().is_some_and(|s| !s.trim().is_empty()),
                    "title cannot be empty; use --reset to clear it"
                );
                ("workspace.rename", json!({"workspaceId":id,"title":title}))
            }
            Workspace::Pin { id } => ("workspace.pin", json!({"workspaceId":id,"pinned":true})),
            Workspace::Unpin { id } => ("workspace.pin", json!({"workspaceId":id,"pinned":false})),
            Workspace::Archive(options) => return options.execute(client, &cli).await,
            Workspace::Restore { id } => ("workspace.restore", json!({"id":id})),
        },
        Command::Agent(a) => match a {
            Agent::List { archived } => ("agent.list", json!({"archived":archived})),
            Agent::Ls(_) => unreachable!(),
            Agent::Inspect(_) | Agent::Open(_) => unreachable!(),
            Agent::Mode(options) => {
                return agent_mode::execute(client, options, cli.json, cli.key.as_deref()).await;
            }
            Agent::Update(options) => {
                return agent_update::execute(client, options, &cli).await;
            }
            Agent::Configure {
                id,
                model,
                mode,
                thinking,
                options,
                clear_options,
            } => {
                let mut config = json!({});
                for (key, value) in [
                    ("modelId", model),
                    ("modeId", mode),
                    ("thinkingOptionId", thinking),
                ] {
                    if let Some(value) = value {
                        config[key] = json!(value);
                    }
                }
                let patch = options.patch();
                if clear_options {
                    config["options"] = json!({"plan_mode":null,"service_tier":null});
                } else if patch != json!({}) {
                    config["options"] = patch;
                }
                ensure!(config != json!({}), "specify at least one provider setting");
                ("agent.configure", json!({"agentId":id,"config":config}))
            }
            Agent::Stop(_) | Agent::Archive(_) | Agent::Delete(_) | Agent::Reload { .. } => {
                unreachable!()
            }
            Agent::Restore { id } => ("agent.restore", json!({"id":id})),
            Agent::Logs(_) => unreachable!(),
            Agent::Rewind(command) => match command {
                Rewind::From { id, sequence, mode } => (
                    "agent.rewind",
                    json!({"id":id,"messageId":format!("prompt:{sequence}"),"mode":mode}),
                ),
                Rewind::Status { id } => ("agent.rewind.status", json!({"id":id})),
                Rewind::KeepOriginal { id, request_id } => (
                    "agent.rewind.keep-original",
                    json!({"id":id,"requestId":request_id}),
                ),
            },
            Agent::Send(send) => return send.execute(client, &cli).await,
            Agent::Attach { .. } | Agent::Detach { .. } => unreachable!(),
            Agent::Wait(_) => unreachable!(),
            Agent::Run(r) => return r.execute(client, home, &cli).await,
            Agent::Import(_) | Agent::Sessions(_) => unreachable!(),
        },
        Command::Provider(Provider::Usage {
            agent,
            refresh,
            report,
        }) => {
            let mut args = json!({"forceRefresh":refresh});
            if let Some(id) = agent {
                args["agentId"] = json!(id);
            }
            if !report.is_empty() {
                args["reportIds"] = json!(report);
            }
            ("provider.usage", args)
        }
        Command::Permit(op) => return permit::execute(client, op, cli.json).await,
        Command::Provider(Provider::Ls { workspace }) => {
            return provider_views::ls(client, workspace, cli.json).await;
        }
        Command::Provider(Provider::Models { provider, thinking }) => {
            return provider_views::models(client, provider, thinking, cli.json).await;
        }
        Command::Provider(Provider::Diagnostic { provider }) => {
            return provider_views::diagnostic(client, provider, cli.json).await;
        }
        Command::Provider(Provider::List { workspace }) => {
            ("provider.list", json!({"workspaceId":workspace}))
        }
        Command::Provider(Provider::Refresh {
            workspace,
            providers,
        }) => (
            "provider.refresh",
            json!({"workspaceId":workspace,"providers":(!providers.is_empty()).then_some(providers)}),
        ),
        Command::Permission(Permission::List { agent }) => ("permission.list", json!({"id":agent})),
        Command::Permission(Permission::Resolve {
            agent,
            request,
            choice,
        }) => (
            "permission.resolve",
            json!({"id":agent,"requestId":request,"choice":choice.replace('-',"_")}),
        ),
        Command::Search {
            workspace,
            query,
            scope,
            limit,
        } => (
            match scope.as_str() {
                "paths" => "index.quick_open",
                "conversations" => "index.conversations",
                _ => "index.search",
            },
            json!({"workspaceId":workspace,"query":query,"limit":limit}),
        ),
        Command::Queue(q) => match q {
            Queue::List { id } => ("queue.list", json!({"id":id})),
            Queue::Edit {
                id,
                message,
                prompt,
            } => (
                "queue.edit",
                json!({"id":id,"messageId":message,"prompt":prompt}),
            ),
            Queue::Remove { id, message } => ("queue.remove", json!({"id":id,"messageId":message})),
            Queue::Promote {
                id,
                message,
                active_turn_behavior,
            } => (
                "queue.promote",
                json!({"id":id,"messageId":message,"activeTurnBehavior":active_turn_behavior}),
            ),
        },
        Command::Terminal(op) => {
            let output = cli.output();
            return terminal::execute(client, op, remote, cli.key, output, cli.quiet).await;
        }
        Command::Exec {
            workspace,
            ref action,
            params,
        } => (
            action.as_str(),
            json!({"workspaceId":workspace,"params":serde_json::from_str::<Value>(&params)?}),
        ),
        Command::Rpc { ref action, params } => (
            action.as_str(),
            match stdin_rpc {
                Some(args) => args,
                None => serde_json::from_str(&params)?,
            },
        ),
        _ => unreachable!(),
    };
    let key = cli.key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let result = client.request_keyed(action, args, &key).await;
    let result = if private_rpc {
        result.map_err(|_| anyhow::anyhow!("private RPC request failed"))?
    } else {
        result?
    };
    print_result(&result, cli.json);
    Ok(())
}
fn main() -> Result<std::process::ExitCode> {
    let mut cli = Cli::parse();
    let password = std::env::var_os("PILSNER_DAEMON_PASSWORD");
    // SAFETY: the CLI is still single-threaded. Consume deployment credentials
    // before constructing Tokio or starting any child processes.
    unsafe {
        std::env::remove_var("PILSNER_DAEMON_PASSWORD");
        std::env::remove_var("PASEO_PASSWORD");
        if matches!(
            cli.command,
            None | Some(Command::Daemon(
                Daemon::Run { .. }
                    | Daemon::BackgroundWorker { .. }
                    | Daemon::Start(_)
                    | Daemon::Restart(_)
            ))
        ) {
            std::env::remove_var("PILSNER_PASSWORD");
        }
    }
    daemon_lifecycle::prepare(&mut cli, password)?;
    run(cli)
}

fn run(cli: Cli) -> Result<std::process::ExitCode> {
    // Nested agent/worktree creation can hold several dispatcher futures at
    // once. Keep the worker count configurable while giving each worker enough
    // stack for the deepest supported launch path.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(8 * 1024 * 1024)
        .build()?;
    runtime.block_on(async move {
        match execute(cli).await {
            Ok(()) => Ok(std::process::ExitCode::SUCCESS),
            Err(error) => match error.downcast::<output::RenderedError>() {
                Ok(error) => {
                    eprintln!("{}", error.0);
                    Ok(std::process::ExitCode::FAILURE)
                }
                Err(error) => Err(error),
            },
        }
    })
}
