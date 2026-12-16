//! Direct Hub commands. Guided setup inspects the running local host.
mod connection;
mod credentials;
mod deploy;
mod discover;
mod export;
mod http;
mod init;
mod login;
mod prompt;
mod run;
mod triggers;

use crate::output::{Output, RenderedError, structured};
use anyhow::{Result, ensure};
use clap::{Args, Subcommand};
use http::Hub;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Args)]
pub(super) struct Options {
    /// Self-hosted Hub origin. Defaults to PILSNER_HUB_URL.
    #[arg(long, global = true)]
    hub: Option<String>,
    /// Organization API key. Prefer PILSNER_HUB_API_KEY for unattended use.
    #[arg(long, global = true, hide_env_values = true)]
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
    Login { origin: Option<String> },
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
    Projects,
    /// Write active trigger definitions as YAML, preserving authored bytes.
    Export {
        #[arg(default_value = ".paseo/triggers")]
        directory: std::path::PathBuf,
        /// Replace existing files with different contents.
        #[arg(long)]
        force: bool,
    },
    /// Validate or install local triggers, or a project workflow with --project.
    Deploy(deploy::Options),
    /// Dispatch a manual trigger. Reuse --delivery-key for retries.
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

async fn request(home: &std::path::Path, options: Options, interactive: bool) -> Result<Rows> {
    match options.command {
        Command::Permissions(action) => {
            ensure!(
                options.hub.is_none(),
                "permissions use only the saved worker origin"
            );
            return connection::permissions(home, action, options.api_key).await;
        }
        Command::Connect(args) => {
            return connection::connect(home, args, options.hub, options.api_key).await;
        }
        Command::Status | Command::Disconnect { .. } => {
            ensure!(
                options.api_key.is_none() && options.hub.is_none(),
                "worker management uses only the registration saved under --home"
            );
            let disconnect = match options.command {
                Command::Disconnect { force } => Some(force),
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
            return login::authorize(home, origin.or(options.hub)).await;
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
        Command::Deploy(options) => deploy::execute(&hub, options).await,
        Command::Run(options) => run::execute(&hub, options, interactive).await,
    }
}

pub(super) async fn execute(
    home: &std::path::Path,
    options: Options,
    output: Output,
    quiet: bool,
) -> Result<()> {
    if matches!(options.command, Command::Init) {
        ensure!(
            matches!(output, Output::Table) && !quiet,
            "hub init requires interactive terminal output"
        );
        return init::execute(home, options.hub, options.api_key).await;
    }
    use std::io::IsTerminal;
    let interactive = !quiet
        && matches!(output, Output::Table)
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal();
    match request(home, options, interactive).await {
        Ok(result) => {
            result.render(output, quiet);
            Ok(())
        }
        Err(error) if !matches!(output, Output::Table) => {
            let body = match error.downcast_ref::<run::Failure>() {
                Some(failure) => json!({"error":failure}),
                None => {
                    json!({"error":{"code":"HUB_REQUEST_FAILED", "message":format!("{error:#}")}})
                }
            };
            Err(RenderedError(structured(output, &body)).into())
        }
        Err(error) => Err(error),
    }
}
