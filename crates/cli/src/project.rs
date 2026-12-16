use crate::output::{Output, RenderedError, structured};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use pilsner_client::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

#[derive(Subcommand)]
pub(crate) enum Project {
    /// List registered projects.
    Ls,
    /// Open the registered checkout at a project's root in Pilsner Desktop.
    Open(crate::workspace_open::Open),
    /// List project records using the original Pilsner fields.
    List,
    /// Register a project directory (default: current directory).
    Create { path: Option<PathBuf> },
    /// Remove a local project registration with no workspaces; keep its files.
    Delete { id: String },
    /// Set a display name or return to the original project name.
    Rename {
        id: String,
        #[arg(required_unless_present = "reset", conflicts_with = "reset")]
        name: Option<String>,
        #[arg(long)]
        reset: bool,
    },
}

#[derive(Deserialize)]
struct Row {
    id: String,
    name: String,
    root: String,
    kind: String,
}

impl Row {
    fn value(&self) -> Value {
        let kind = if self.kind == "directory" {
            "non_git"
        } else {
            &self.kind
        };
        json!({"projectId":self.id,"name":self.name,"kind":kind,"path":self.root})
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Removed {
    project_id: String,
    removed_workspace_ids: Vec<String>,
}

struct Request {
    action: &'static str,
    error_code: &'static str,
    args: Value,
}

pub(super) fn absolute_local_path(path: PathBuf) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut resolved = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            part => resolved.push(part),
        }
    }
    Ok(resolved)
}

fn project_path(path: Option<PathBuf>, remote: bool) -> Result<String> {
    let path = if remote {
        path.context("Project path is required when targeting a daemon explicitly")?
    } else {
        absolute_local_path(path.unwrap_or_else(|| ".".into()))?
    };
    path.into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid path encoding"))
}

impl Project {
    fn request(&self, remote: bool) -> Result<Request> {
        match self {
            Self::Open(_) => unreachable!(),
            Self::Ls | Self::List => Ok(Request {
                action: "project.list",
                error_code: "PROJECT_LIST_FAILED",
                args: json!({}),
            }),
            Self::Create { path } => Ok(Request {
                action: "project.create",
                error_code: "PROJECT_CREATE_FAILED",
                args: json!({"cwd":project_path(path.clone(), remote)?}),
            }),
            Self::Delete { id } => {
                require_delete_owner(remote)?;
                Ok(Request {
                    action: "project.delete",
                    error_code: "PROJECT_DELETE_FAILED",
                    args: json!({"projectId":id}),
                })
            }
            Self::Rename { id, name, reset } => {
                ensure!(
                    *reset || name.as_deref().is_some_and(|s| !s.trim().is_empty()),
                    "project name cannot be empty; use --reset to clear it"
                );
                Ok(Request {
                    action: "project.rename",
                    error_code: "PROJECT_RENAME_FAILED",
                    args: json!({"projectId":id,"customName":name}),
                })
            }
        }
    }
}

pub(super) fn require_delete_owner(remote: bool) -> Result<()> {
    ensure!(
        !remote
            && !crate::launch_scope::Scope::from_env()?.is_bound()
            && std::env::var_os("PILSNER_AGENT_SERVER_ID").is_none(),
        "project deletion requires a local owner outside an agent launch context"
    );
    Ok(())
}

pub(super) fn render_error(error: anyhow::Error, output: Output, code: &str) -> anyhow::Error {
    if matches!(output, Output::Table) {
        error
    } else {
        RenderedError(structured(
            output,
            &json!({"error":{"code":code,"message":error.to_string()}}),
        ))
        .into()
    }
}

fn table(rows: &[Row], quiet: bool) {
    if quiet {
        for row in rows {
            println!("{}", row.id);
        }
    } else if rows.is_empty() {
        println!("No results");
    } else {
        println!("{:<36}  {:<24}  {:<10}  PATH", "PROJECT ID", "NAME", "KIND");
        for row in rows {
            let kind = if row.kind == "directory" {
                "non_git"
            } else {
                &row.kind
            };
            println!(
                "{:<36}  {:<24}  {:<10}  {}",
                row.id, row.name, kind, row.root
            );
        }
    }
}

fn render(
    op: Project,
    result: Value,
    output: Output,
    quiet: bool,
    legacy_json: bool,
) -> Result<()> {
    match op {
        Project::Open(_) => unreachable!(),
        Project::List if matches!(output, Output::Table) && !quiet => {
            crate::print_result(&result, false);
        }
        Project::List if !matches!(output, Output::Table) => {
            println!("{}", structured(output, &result));
        }
        Project::Ls | Project::List => {
            let rows: Vec<Row> =
                serde_json::from_value(result).context("invalid project list from host")?;
            if matches!(output, Output::Table) {
                table(&rows, quiet);
            } else {
                let projected: Vec<Value> = rows.iter().map(Row::value).collect();
                println!("{}", structured(output, &json!(projected)));
            }
        }
        Project::Create { .. } if legacy_json => println!("{}", structured(output, &result)),
        Project::Create { .. } => {
            let row: Row =
                serde_json::from_value(result).context("invalid registered project from host")?;
            if matches!(output, Output::Table) {
                table(&[row], quiet);
            } else {
                println!("{}", structured(output, &row.value()));
            }
        }
        Project::Delete { .. } => {
            let result: Removed =
                serde_json::from_value(result).context("invalid deleted project from host")?;
            if matches!(output, Output::Table) {
                if quiet {
                    println!("{}", result.project_id);
                } else {
                    println!("{:<36}  REMOVED WORKSPACES", "PROJECT ID");
                    println!(
                        "{:<36}  {}",
                        result.project_id,
                        result.removed_workspace_ids.len()
                    );
                }
            } else {
                println!(
                    "{}",
                    structured(
                        output,
                        &json!({
                            "projectId": result.project_id,
                            "removedWorkspaceIds": result.removed_workspace_ids,
                        })
                    )
                );
            }
        }
        Project::Rename { .. } => {
            if matches!(output, Output::Table) {
                let id = result["projectId"]
                    .as_str()
                    .context("invalid renamed project from host")?;
                if quiet {
                    println!("{id}");
                } else {
                    println!("{:<36}  NAME", "PROJECT ID");
                    println!("{id:<36}  {}", result["name"].as_str().unwrap_or(""));
                }
            } else {
                println!("{}", structured(output, &result));
            }
        }
    }
    Ok(())
}

pub(crate) async fn execute(
    home: &Path,
    host: Option<&str>,
    op: Project,
    key: Option<String>,
    output: Output,
    quiet: bool,
    legacy_json: bool,
) -> Result<()> {
    let preparation_code = match &op {
        Project::Create { path: None } if host.is_some() => "MISSING_PATH",
        Project::Create { .. } => "PROJECT_CREATE_FAILED",
        Project::Rename { .. } => "MISSING_NAME",
        Project::Delete { .. } => "PROJECT_DELETE_FAILED",
        _ => "PROJECT_LIST_FAILED",
    };
    let request = op
        .request(host.is_some())
        .map_err(|e| render_error(e, output, preparation_code))?;
    let mut client: Client = crate::connect(home, host)
        .await
        .map_err(|e| render_error(e, output, "DAEMON_NOT_RUNNING"))?;
    let key = key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let result = client
        .request_keyed(request.action, request.args, &key)
        .await
        .and_then(|result| render(op, result, output, quiet, legacy_json));
    let result = if host.is_some_and(|uri| uri.starts_with("ssh://")) {
        result.and(client.close().await)
    } else {
        result
    };
    result.map_err(|e| render_error(e, output, request.error_code))
}
