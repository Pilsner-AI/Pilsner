//! Project workspace descriptors without exposing host metadata or child agents.
use crate::{
    directory::{request, workspace},
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use pilsner_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, Write},
    time::Duration,
};
use tokio::time::Instant;

#[derive(Args)]
pub(super) struct Create {
    #[arg(conflicts_with = "path")]
    directory: Option<std::path::PathBuf>,
    #[arg(long)]
    path: Option<std::path::PathBuf>,
    /// Keep the directory or create an isolated Git checkout.
    #[arg(long, value_parser = ["local", "worktree"])]
    isolation: Option<String>,
    #[arg(long)]
    project: Option<String>,
    #[arg(long, conflicts_with = "title")]
    name: Option<String>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long, conflicts_with = "no_background")]
    background: bool,
    /// Override a background launch workspace and show the new workspace.
    #[arg(long)]
    no_background: bool,
    #[arg(long, value_enum)]
    mode: Option<crate::worktree::Mode>,
    #[arg(long)]
    worktree_slug: Option<String>,
    #[arg(long)]
    new_branch: Option<String>,
    #[arg(long)]
    base: Option<String>,
    #[arg(long)]
    branch: Option<String>,
    #[arg(long, value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
    pr_number: Option<u64>,
    #[arg(long, value_parser = ["github", "gitlab", "gitea", "forgejo", "codeberg"])]
    forge: Option<String>,
}

impl Create {
    pub(super) async fn execute(self, client: &mut Client, cli: &crate::Cli) -> Result<()> {
        let output = cli.output();
        self.create(client, cli).await.map_err(|error| {
            if matches!(output, Output::Table) {
                return error;
            }
            RenderedError(structured(
                output,
                &json!({"error":{"code":"WORKSPACE_CREATE_FAILED","message":error.to_string()}}),
            ))
            .into()
        })
    }

    async fn create(self, client: &mut Client, cli: &crate::Cli) -> Result<()> {
        use crate::worktree::Mode;
        let remote = cli.host.is_some();
        let scope = Scope::from_env()?;
        scope.verify_host(&client.info, remote)?;
        let tree = self.isolation.as_deref() == Some("worktree");
        let legacy = self.isolation.is_none()
            && self.path.is_none()
            && self.title.is_none()
            && !self.no_background
            && !cli.quiet
            && cli.output_format.is_none();
        ensure!(
            tree || (self.mode.is_none()
                && self.worktree_slug.is_none()
                && self.new_branch.is_none()
                && self.base.is_none()
                && self.branch.is_none()
                && self.pr_number.is_none()
                && self.forge.is_none()),
            "checkout options require --isolation worktree"
        );
        if let Some(project) = &self.project {
            ensure!(valid_id(project, 256), "invalid project ID");
            ensure!(
                client.info["features"]["pilsnerWorkspaceProject"] == true,
                "Update the host to select an existing project."
            );
        }
        let path = self.path.or(self.directory);
        let title = self.title.or(self.name);
        let key = cli
            .key
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let id = if !tree && !scope.is_bound() {
            // Existing project grouping allows an unrelated local directory.
            let mut args = json!({"cwd":crate::path_arg(path,remote)?,"name":title,"background":self.background});
            if let Some(id) = self.project {
                args["projectId"] = json!(id);
            }
            let made = client.request_keyed("workspace.create", args, &key).await?;
            if legacy {
                crate::print_result(&made, cli.json);
                return Ok(());
            }
            made["id"]
                .as_str()
                .context("missing created workspace")?
                .to_owned()
        } else {
            ensure!(
                client.info["features"]["pilsnerManagedWorktrees"] == true,
                "update the host to create scoped or isolated workspaces"
            );
            let mode = self.mode.map(|mode| match mode {
                Mode::BranchOff => "branch-off",
                Mode::CheckoutBranch => "checkout-branch",
                Mode::CheckoutPr => "checkout-pr",
            });
            let background = (self.background || self.no_background).then_some(self.background);
            let mut args = json!({"isolation":if tree {"worktree"} else {"local"},
                "title":title,"background":background,"projectId":self.project,"mode":mode,
                "worktreeSlug":self.worktree_slug,"branchName":self.new_branch,"baseBranch":self.base,
                "branch":self.branch,"prNumber":self.pr_number,"forge":self.forge});
            if path.is_some() || (!scope.is_bound() && self.project.is_none()) {
                args["path"] = json!(crate::path_arg(path, remote)?);
            }
            let made = client
                .request_keyed("mcp.workspace.create", scope.request(args), &key)
                .await?;
            let id = made["workspaceId"]
                .as_str()
                .context("missing created workspace")?
                .to_owned();
            if legacy {
                let raw = client.request("workspace.get", json!({"id":id})).await?;
                crate::print_result(&raw, cli.json);
                return Ok(());
            }
            id
        };
        let row = by_id(client, &id, Instant::now() + Duration::from_secs(60))
            .await
            .with_context(|| format!("workspace {id} was created but its view is unavailable"))?;
        print(&[row], false, true, cli.output(), cli.quiet)
    }
}

#[derive(Args)]
pub(super) struct Archive {
    id: String,
    /// Move the idle managed checkout to a recovery path, preserving all files.
    #[arg(long)]
    force: bool,
}

impl Archive {
    pub(super) async fn execute(self, client: &mut Client, cli: &crate::Cli) -> Result<()> {
        let output = cli.output();
        let result = async {
            ensure!(valid_id(&self.id, 256), "invalid workspace ID");
            let scope = Scope::from_env()?;
            ensure!(
                !self.force || (cli.host.is_none() && !scope.is_bound()),
                "forced worktree retirement requires an unscoped local owner"
            );
            scope.verify_host(&client.info, cli.host.is_some())?;
            let key = cli
                .key
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let archived = client
                .request_keyed(
                    "workspace.archive.scoped",
                    scope.request(json!({"workspaceId":self.id,"force":self.force})),
                    &key,
                )
                .await?;
            ensure!(
                archived["workspaceId"] == self.id,
                "host returned another workspace"
            );
            ensure!(
                archived["status"] == "archived",
                "invalid workspace archive status"
            );
            let at = archived["archivedAt"]
                .as_str()
                .context("workspace archive did not return a timestamp")?;
            if cli.quiet {
                println!("{}", self.id);
            } else if cli.json && cli.output_format.is_none() && !self.force {
                crate::print_result(&json!({"archived":true,"archivedAt":at}), true);
            } else if !matches!(output, Output::Table) {
                println!("{}", structured(output, &archived));
            } else {
                println!(
                    "{:<24}  {:<10}  {:<26}  RETAINED PATH / REASON",
                    "WORKSPACE ID", "STATUS", "ARCHIVED AT"
                );
                let retained = &archived["directoryLeftBehind"];
                match (retained["path"].as_str(), retained["reason"].as_str()) {
                    (Some(path), Some(reason)) => {
                        println!(
                            "{:<24}  {:<10}  {at:<26}  {path} ({reason})",
                            self.id, "archived"
                        );
                    }
                    _ => println!("{:<24}  {:<10}  {at}", self.id, "archived"),
                }
            }
            Ok(())
        }
        .await;
        result.map_err(|error| {
            crate::worktree::render_error(error, output, "WORKSPACE_ARCHIVE_FAILED")
        })
    }
}

async fn by_id(client: &mut Client, id: &str, deadline: Instant) -> Result<Row> {
    let mut reply = request(
        client,
        deadline,
        json!({"type":"fetch_workspace_request","workspaceId":id}),
        "fetch_workspace_response",
    )
    .await?;
    let value = reply["workspace"].take();
    ensure!(value["id"] == id, "launch workspace is unavailable");
    Row::try_from(value)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    id: String,
    project_display_name: String,
    name: String,
    workspace_kind: String,
    status: String,
    workspace_directory: String,
    #[serde(default)]
    background: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    workspace_id: String,
    project: String,
    name: String,
    isolation: &'static str,
    status: String,
    cwd: String,
    background: bool,
}

impl TryFrom<Value> for Row {
    type Error = anyhow::Error;
    fn try_from(value: Value) -> Result<Self> {
        let w: Descriptor =
            serde_json::from_value(value).context("invalid workspace descriptor")?;
        ensure!(valid_id(&w.id, 256), "invalid workspace identity");
        Ok(Self {
            workspace_id: w.id,
            project: w.project_display_name,
            name: w.name,
            isolation: if w.workspace_kind == "worktree" {
                "worktree"
            } else {
                "local"
            },
            status: w.status,
            cwd: w.workspace_directory,
            background: w.background,
        })
    }
}

async fn rows(client: &mut Client, include_background: bool, remote: bool) -> Result<Vec<Row>> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let scope = workspace(client, Scope::from_env()?, remote, deadline).await?;
    if let Some(id) = scope {
        let row = by_id(client, &id, deadline).await?;
        return Ok(if include_background || !row.background {
            vec![row]
        } else {
            Vec::new()
        });
    }
    let mut query = json!({"type":"fetch_workspaces_request","page":{"limit":200}});
    if include_background {
        query["filter"] = json!({"includeBackground":true});
    }
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut cursors = HashSet::new();
    loop {
        let mut page =
            request(client, deadline, query.clone(), "fetch_workspaces_response").await?;
        let entries = page["entries"]
            .as_array_mut()
            .context("invalid workspace page")?;
        ensure!(entries.len() <= 200, "oversized workspace page");
        let empty = entries.is_empty();
        for entry in entries.drain(..) {
            let row = Row::try_from(entry)?;
            if (include_background || !row.background) && seen.insert(row.workspace_id.clone()) {
                rows.push(row);
            }
        }
        let info = page["pageInfo"]
            .as_object()
            .context("missing workspace page information")?;
        let Some(cursor) = info.get("nextCursor").filter(|c| !c.is_null()) else {
            ensure!(
                info.get("hasMore") != Some(&Value::Bool(true)),
                "missing workspace cursor"
            );
            return Ok(rows);
        };
        let cursor = cursor
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 65536)
            .context("invalid workspace cursor")?;
        ensure!(
            !empty && cursors.insert(cursor.to_owned()),
            "workspace cursor did not advance"
        );
        query["page"]["cursor"] = json!(cursor);
    }
}

pub(super) async fn list(
    client: &mut Client,
    background: bool,
    remote: bool,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let rows = rows(client, background, remote).await.map_err(|error| {
        if matches!(output, Output::Table) {
            error
        } else {
            RenderedError(structured(
                output,
                &json!({"error":{"code":"WORKSPACE_LIST_FAILED","message":error.to_string()}}),
            ))
            .into()
        }
    })?;
    print(&rows, background, false, output, quiet)
}

fn print(rows: &[Row], background: bool, single: bool, output: Output, quiet: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if quiet {
        for row in rows {
            writeln!(out, "{}", row.workspace_id)?;
        }
    } else if !matches!(output, Output::Table) {
        let data = if single {
            json!(rows.first().context("missing workspace")?)
        } else {
            json!(rows)
        };
        writeln!(out, "{}", structured(output, &data))?;
    } else if rows.is_empty() {
        writeln!(out, "No results")?;
    } else {
        let extra = if background { "  BACKGROUND" } else { "" };
        writeln!(
            out,
            "{:<20}  {:<20}  {:<22}  {:<10}  {:<10}  CWD{extra}",
            "WORKSPACE ID", "PROJECT", "NAME", "ISOLATION", "STATUS"
        )?;
        for row in rows {
            let extra = if row.background { "  yes" } else { "" };
            writeln!(
                out,
                "{:<20}  {:<20}  {:<22}  {:<10}  {:<10}  {}{extra}",
                row.workspace_id, row.project, row.name, row.isolation, row.status, row.cwd
            )?;
        }
    }
    Ok(())
}
