//! Direct Hub commands. Guided setup inspects the running local host.
mod connection;
mod credentials;
mod deploy;
mod discover;
mod error;
mod export;
mod help;
mod http;
mod init;
mod login;
mod prompt;
mod reporter;
mod run;
mod triggers;

use crate::output::{Output, RenderedError, structured};
use anyhow::{Result, ensure};
use clap::{Args, Subcommand};
use error::CommandError;
use http::Hub;
use reporter::Reporter;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Args)]
#[command(after_help = help::RESOLUTION)]
pub(super) struct Options {
    /// Self-hosted Hub origin; see the selection order below.
    #[arg(long, global = true)]
    hub: Option<String>,
    /// Organization API key. Prefer PILSNER_HUB_API_KEY for unattended use.
    #[arg(long, global = true, hide_env_values = true, value_name = "SECRET")]
    api_key: Option<String>,
    #[command(subcommand)]
    command: Command,
}

impl Options {
    pub(super) fn uses_local_worker(&self) -> bool {
        matches!(
            self.command,
            Command::Connect(_)
                | Command::Init
                | Command::Logout {
                    disconnect_daemon: true,
                    ..
                }
                | Command::Status
                | Command::Disconnect { .. }
                | Command::Permissions(_)
        )
    }
}

#[derive(Subcommand)]
enum Command {
    /// Interactively create and optionally deploy a starter trigger in this workspace.
    Init,
    /// Authorize this CLI through a self-hosted Hub's browser approval page.
    #[command(after_help = help::RESOLUTION)]
    Login {
        /// Self-hosted Hub origin.
        origin: Option<String>,
    },
    /// Remove the active saved CLI login from this home.
    Logout {
        /// Also revoke the worker if it belongs to this login's Hub.
        #[arg(long)]
        disconnect_daemon: bool,
        /// Forget the matching registration locally without contacting Hub.
        #[arg(long, requires = "disconnect_daemon")]
        force: bool,
    },
    /// Register this home with Hub; execution requires explicit workspace grants.
    #[command(after_help = help::RESOLUTION)]
    Connect(connection::Connect),
    /// Verify this home's worker registration without claiming work.
    Status,
    /// Inspect or update this worker's workspace grants.
    #[command(subcommand)]
    Permissions(connection::Permissions),
    /// Revoke the worker and forget its local registration.
    Disconnect {
        /// Only remove local authority. The registration will remain on the Hub.
        #[arg(long)]
        force: bool,
    },
    /// List the organization's active projects.
    #[command(after_help = help::RESOLUTION)]
    Projects,
    /// Write active trigger definitions as YAML, preserving authored bytes.
    #[command(after_help = help::RESOLUTION)]
    Export {
        #[arg(default_value = ".paseo/triggers")]
        directory: std::path::PathBuf,
        /// Replace existing files with different contents.
        #[arg(long)]
        force: bool,
    },
    /// Validate or install local triggers, or a project workflow with --project.
    #[command(after_help = help::RESOLUTION)]
    Deploy(deploy::Options),
    /// Dispatch a manual trigger. Reuse --delivery-key for retries.
    #[command(after_help = help::RESOLUTION)]
    Run(run::Options),
}

#[derive(Deserialize, Serialize)]
struct Project {
    id: Uuid,
    name: String,
    slug: String,
}

#[derive(Deserialize)]
struct Directory {
    projects: Vec<Project>,
}

fn cell(field: &str) -> String {
    field
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

struct Rows {
    data: Value,
    columns: &'static [(&'static str, &'static str)],
    id: &'static str,
}

impl Rows {
    fn render(self, output: Output, quiet: bool) {
        if !quiet && !matches!(output, Output::Table) {
            println!("{}", structured(output, &self.data));
            return;
        }
        let items = self.data.get("projects").unwrap_or(&self.data);
        let rows = items
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(items));
        if !quiet {
            println!(
                "{}",
                self.columns
                    .iter()
                    .map(|(header, _)| *header)
                    .collect::<Vec<_>>()
                    .join("\t")
            );
        }
        for row in rows {
            let field = |key: &str| match &row[key] {
                Value::String(s) => cell(s),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            if quiet {
                println!("{}", field(self.id));
            } else {
                println!(
                    "{}",
                    self.columns
                        .iter()
                        .map(|(_, key)| {
                            if *key == "origin" && row.get("origin").is_none() {
                                cell(self.data["origin"].as_str().unwrap_or_default())
                            } else {
                                field(key)
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\t")
                );
            }
        }
    }
}

async fn request(
    home: &std::path::Path,
    options: Options,
    interactive: bool,
    reporter: Reporter,
) -> Result<Rows> {
    match options.command {
        Command::Permissions(action) => {
            ensure!(
                options.hub.is_none(),
                "permissions use only the saved worker origin"
            );
            if !matches!(action, connection::Permissions::List) {
                reporter.progress(format_args!("Updating Hub worker permissions"));
            }
            return connection::permissions(home, action, options.api_key).await;
        }
        Command::Connect(args) => {
            reporter.progress(format_args!("Connecting this worker to Hub"));
            return connection::connect(home, args, options.hub, options.api_key).await;
        }
        Command::Status | Command::Disconnect { .. } => {
            ensure!(
                options.api_key.is_none() && options.hub.is_none(),
                "worker management uses only the registration saved under --home"
            );
            let disconnect = match options.command {
                Command::Disconnect { force } => {
                    reporter.progress(format_args!("Disconnecting this Hub worker"));
                    Some(force)
                }
                _ => None,
            };
            return connection::manage(home, disconnect).await;
        }
        Command::Login { origin } => {
            ensure!(
                options.api_key.is_none(),
                "login uses browser approval, omit --api-key"
            );
            ensure!(
                origin.is_none() || options.hub.is_none(),
                "specify one Hub origin"
            );
            return login::authorize(home, origin.or(options.hub), reporter).await;
        }
        Command::Logout {
            disconnect_daemon,
            force,
        } => {
            ensure!(
                options.hub.is_none() && options.api_key.is_none(),
                "logout removes the active saved login"
            );
            let (origin, disconnected) =
                credentials::logout(home, disconnect_daemon.then_some(force)).await?;
            let status = if origin.is_some() {
                reporter.progress(format_args!("Logged out of Hub"));
                "logged_out"
            } else {
                "not_logged_in"
            };
            let mut data =
                json!({"origin":origin,"status":status,"daemonDisconnected":disconnected});
            if force && disconnected {
                data["warning"] = json!(connection::LOCAL_ONLY);
            }
            return Ok(Rows {
                data,
                id: "status",
                columns: &[
                    ("HUB", "origin"),
                    ("STATUS", "status"),
                    ("DAEMON DISCONNECTED", "daemonDisconnected"),
                    ("WARNING", "warning"),
                ],
            });
        }
        _ => {}
    }
    let hub = Hub::new(home, options.hub, options.api_key)?;
    match options.command {
        Command::Login { .. }
        | Command::Logout { .. }
        | Command::Connect(_)
        | Command::Permissions(_)
        | Command::Init
        | Command::Status
        | Command::Disconnect { .. } => unreachable!(),
        Command::Projects => {
            reporter.progress(format_args!("Listing Hub projects"));
            let listing: Directory = hub.get("/api/v1/projects").await?;
            ensure!(
                listing
                    .projects
                    .iter()
                    .all(|p| !p.slug.is_empty() && !p.name.is_empty()),
                "Hub returned an incomplete project listing"
            );
            Ok(Rows {
                data: json!({"origin":hub.origin,"projects":listing.projects}),
                id: "id",
                columns: &[
                    ("SLUG", "slug"),
                    ("NAME", "name"),
                    ("ID", "id"),
                    ("HUB", "origin"),
                ],
            })
        }
        Command::Export { directory, force } => {
            reporter.progress(format_args!("Exporting Hub triggers"));
            let directory = std::path::absolute(directory)?;
            let files: Vec<_> = triggers::list(&hub)
                .await?
                .into_iter()
                .map(|row| (row.name, row.yaml))
                .collect();
            let (exported, unchanged) = export::write(&directory, &files, force)?;
            Ok(Rows {
                data: json!({"origin":hub.origin,"directory":directory,"exported":exported,"unchanged":unchanged}),
                id: "directory",
                columns: &[
                    ("DIRECTORY", "directory"),
                    ("EXPORTED", "exported"),
                    ("UNCHANGED", "unchanged"),
                    ("HUB", "origin"),
                ],
            })
        }
        Command::Deploy(options) => {
            reporter.progress(format_args!("Processing Hub deployment"));
            deploy::execute(&hub, options).await
        }
        Command::Run(options) => {
            reporter.progress(format_args!("Preparing Hub run"));
            run::execute(&hub, options, interactive).await
        }
    }
}

pub(super) async fn execute(
    home: &std::path::Path,
    options: Options,
    output: Output,
    quiet: bool,
) -> Result<()> {
    // Only build diagnostics from safe text; also redact supplied credentials in any
    // displayed context, for example when another argument repeats a secret.
    let secrets = [
        options.api_key.clone(),
        std::env::var("PILSNER_HUB_API_KEY").ok(),
    ];
    match execute_inner(home, options, output, quiet).await {
        Ok(()) => Ok(()),
        Err(error) => {
            let error = CommandError::from_error(error).redact(secrets.into_iter().flatten());
            let rendered = if matches!(output, Output::Table) {
                format!("Error: {error}")
            } else {
                structured(output, &json!({"error":error}))
            };
            Err(RenderedError(rendered).into())
        }
    }
}

async fn execute_inner(
    home: &std::path::Path,
    options: Options,
    output: Output,
    quiet: bool,
) -> Result<()> {
    if matches!(options.command, Command::Init) {
        if !matches!(output, Output::Table) || quiet {
            return Err(CommandError::new(
                "HUB_INIT_INTERACTIVE_REQUIRED",
                "hub init requires interactive terminal output",
            )
            .into());
        }
        return init::execute(home, options.hub, options.api_key).await;
    }
    use std::io::IsTerminal;
    let interactive = !quiet
        && matches!(output, Output::Table)
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal();
    request(home, options, interactive, Reporter(output, quiet))
        .await?
        .render(output, quiet);
    Ok(())
}
