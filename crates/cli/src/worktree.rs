//! Managed worktrees use the selected host's registry and creation journal.
use crate::launch_scope::Scope;
use crate::output::{Output, RenderedError, structured};
use anyhow::{Context, Result, ensure};
use clap::{Subcommand, ValueEnum};
use pilsner_client::Client;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Clone, Copy, ValueEnum, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Mode {
    BranchOff,
    CheckoutBranch,
    CheckoutPr,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List this repository's active managed checkouts.
    #[command(alias = "list")]
    Ls {
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Create an isolated checkout without running setup scripts.
    Create {
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, value_enum)]
        mode: Mode,
        #[arg(long)]
        new_branch: Option<String>,
        /// Bare names prefer a cached origin branch. Use refs/heads/ for local commits.
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        pr_number: Option<u64>,
    },
    /// Archive an idle worktree and its agents. Keep the checkout and branch for recovery.
    Archive {
        /// Directory name, branch or absolute path.
        name: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Move the idle managed checkout to a recovery path, preserving all files.
        #[arg(long)]
        force: bool,
    },
}

pub(super) fn render_error(error: anyhow::Error, output: Output, code: &str) -> anyhow::Error {
    if matches!(output, Output::Table) {
        return error;
    }
    RenderedError(structured(
        output,
        &json!({"error":{"code":code,"message":error.to_string()}}),
    ))
    .into()
}

impl Command {
    fn request(self, info: &Value, remote: bool) -> Result<Value> {
        let scope = Scope::from_env()?;
        scope.verify_host(info, remote)?;
        let (cwd, mut args) = match self {
            Self::Ls { cwd } => (cwd, json!({})),
            Self::Archive { cwd, name, force } => {
                ensure!(
                    !force || (!remote && !scope.is_bound()),
                    "forced worktree retirement requires an unscoped local owner"
                );
                let mut args = json!({"name":name});
                if force {
                    args["force"] = json!(true);
                }
                (cwd, args)
            }
            Self::Create {
                cwd,
                mode,
                new_branch,
                base,
                branch,
                pr_number,
            } => {
                let args = match mode {
                    Mode::BranchOff => {
                        ensure!(
                            new_branch.is_some() && branch.is_none() && pr_number.is_none(),
                            "branch-off requires --new-branch and accepts only --base"
                        );
                        json!({"isolation":"worktree","mode":"branch-off","branchName":new_branch,"baseBranch":base})
                    }
                    Mode::CheckoutBranch => {
                        ensure!(
                            branch.is_some()
                                && new_branch.is_none()
                                && base.is_none()
                                && pr_number.is_none(),
                            "checkout-branch requires only --branch"
                        );
                        json!({"isolation":"worktree","mode":"checkout-branch","branch":branch})
                    }
                    Mode::CheckoutPr => {
                        ensure!(
                            pr_number.is_some()
                                && branch.is_none()
                                && base.is_none()
                                && new_branch.is_none(),
                            "checkout-pr requires only --pr-number"
                        );
                        json!({"isolation":"worktree","mode":"checkout-pr","prNumber":pr_number,"forge":"github"})
                    }
                };
                (cwd, args)
            }
        };
        if cwd.is_some() || (scope.workspace.is_none() && scope.agent.is_none()) {
            args["path"] = json!(crate::path_arg(cwd, remote)?);
        }
        Ok(scope.request(args))
    }
}

pub(crate) async fn execute(
    client: &mut Client,
    op: Command,
    remote: bool,
    output: Output,
    quiet: bool,
    key: Option<String>,
) -> Result<()> {
    let (action, code) = match op {
        Command::Ls { .. } => ("managed.worktree.list", "WORKTREE_LIST_FAILED"),
        Command::Create { .. } => ("managed.worktree.create", "WORKTREE_CREATE_FAILED"),
        Command::Archive { .. } => ("managed.worktree.archive", "WORKTREE_ARCHIVE_FAILED"),
    };
    let result = async {
        ensure!(
            client.info["features"]["pilsnerManagedWorktrees"] == true,
            "update the host to manage worktrees"
        );
        let args = op.request(&client.info, remote)?;
        let key = key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let result = client.request_keyed(action, args, &key).await?;
        if matches!(output, Output::Table) {
            table(action, &result, quiet)?;
        } else {
            println!("{}", structured(output, &result));
        }
        Ok(())
    }
    .await;
    result.map_err(|e| render_error(e, output, code))
}

fn table(action: &str, data: &Value, quiet: bool) -> Result<()> {
    let text = |v: &Value| -> Result<String> {
        Ok(v.as_str().context("invalid worktree response")?.to_owned())
    };
    match action {
        "managed.worktree.list" => {
            let rows = data.as_array().context("invalid worktree list")?;
            if !quiet {
                if rows.is_empty() {
                    println!("No results");
                    return Ok(());
                }
                println!("{:<20}  {:<25}  {:<45}  AGENT", "NAME", "BRANCH", "CWD");
            }
            for row in rows {
                let name = text(&row["name"])?;
                if quiet {
                    println!("{name}");
                } else {
                    println!(
                        "{name:<20}  {:<25}  {:<45}  {}",
                        text(&row["branch"])?,
                        text(&row["cwd"])?,
                        text(&row["agent"])?
                    );
                }
            }
        }
        "managed.worktree.create" => {
            let path = text(&data["worktreePath"])?;
            if quiet {
                println!("{path}");
            } else {
                println!("{:<24}  {:<28}  PATH", "NAME", "BRANCH");
                println!(
                    "{:<24}  {:<28}  {path}",
                    text(&data["name"])?,
                    text(&data["branchName"])?
                );
            }
        }
        _ => {
            let name = text(&data["name"])?;
            if quiet {
                println!("{name}");
            } else {
                let retained = &data["directoryLeftBehind"];
                println!(
                    "{name}  archived  {}: {}",
                    text(&retained["reason"])?,
                    text(&retained["path"])?
                );
            }
        }
    }
    Ok(())
}
