//! Scoped agent lifecycle commands with legacy JSON receipts.
use crate::{
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use pilsner_client::Client;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

#[derive(Args)]
#[group(required = true, multiple = false, args = ["id", "all", "cwd"])]
pub(super) struct Stop {
    /// Agent ID or unique prefix.
    id: Option<String>,
    /// Interrupt active agents in the current scope.
    #[arg(long)]
    all: bool,
    /// Interrupt active agents in this directory and its descendants.
    #[arg(long, value_name = "PATH")]
    cwd: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct Archive {
    /// Agent ID or unique prefix.
    id: String,
    /// Interrupt the active turn before archiving.
    #[arg(long)]
    force: bool,
}

pub(super) enum Command {
    Stop(Stop),
    Archive(Archive),
}

#[derive(Clone, Copy)]
pub(super) struct Format {
    pub output: Output,
    pub quiet: bool,
    pub raw_json: bool,
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    command: Command,
    format: Format,
    key: Option<&str>,
) -> Result<()> {
    let archive = matches!(command, Command::Archive(_));
    run(home, host, command, format, key).await.map_err(|e| {
        if matches!(format.output, Output::Table) {
            return e;
        }
        let code = if archive {
            "ARCHIVE_FAILED"
        } else {
            "STOP_AGENT_FAILED"
        };
        RenderedError(structured(
            format.output,
            &json!({"error":{"code":code,"message":e.to_string()}}),
        ))
        .into()
    })
}

async fn run(
    home: &Path,
    host: Option<&str>,
    command: Command,
    format: Format,
    key: Option<&str>,
) -> Result<()> {
    let remote = host.is_some();
    let (archive, id, cwd, all, force) = match command {
        Command::Stop(op) => (false, op.id, op.cwd, op.all, false),
        Command::Archive(op) => (true, Some(op.id), None, false, op.force),
    };
    let id = id.as_deref().map(str::trim);
    ensure!(
        id.is_none_or(|id| valid_id(id, 256)),
        "invalid agent ID or prefix"
    );
    let cwd = cwd
        .as_deref()
        .map(|path| directory(path, remote))
        .transpose()?;
    let scope = Scope::from_env()?;
    let mut client = crate::connect(home, host).await?;
    let result = async {
        let scoped = scope.workspace.is_some() || scope.agent.is_some();
        if scoped {
            match std::env::var("PILSNER_AGENT_SERVER_ID") {
                Ok(server) => ensure!(
                    client.info["serverId"] == server,
                    "launch workspace belongs to a different host"
                ),
                Err(std::env::VarError::NotPresent) => ensure!(
                    !remote,
                    "cannot verify the launch workspace on a remote host"
                ),
                Err(_) => anyhow::bail!("invalid PILSNER_AGENT_SERVER_ID launch scope"),
            }
        }
        if client.info["features"]["pilsnerAgentLifecycle"] != true {
            let legacy = id
                .filter(|id| format.raw_json && !format.quiet && !scoped && !force && full_id(id))
                .context("Update the host to use scoped agent lifecycle commands")?;
            return request(
                &mut client,
                if archive {
                    "agent.archive"
                } else {
                    "agent.stop"
                },
                json!({"id":legacy}),
                key,
            )
            .await;
        }
        let receipt = request(
            &mut client,
            if archive {
                "agent.lifecycle.archive"
            } else {
                "agent.lifecycle.stop"
            },
            scope.request(json!({"id":id,"cwd":cwd,"all":all,"force":force,
                "holdIdle":!archive && id.is_some() && format.raw_json && !format.quiet})),
            key,
        )
        .await?;
        validate(&receipt, archive)?;
        if format.raw_json && !format.quiet && id.is_some() {
            return Ok(if archive {
                json!({"archived":true,"archivedAt":receipt["archivedAt"]})
            } else {
                json!({"stopped":receipt["stopped"]})
            });
        }
        Ok(if archive {
            receipt
        } else {
            json!({"stoppedCount":receipt["stoppedCount"],"agentIds":receipt["agentIds"]})
        })
    }
    .await;
    let _ = client.close().await;
    print(&result?, archive, format)
}

fn directory(path: &Path, remote: bool) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty(), "--cwd cannot be empty");
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        ensure!(!remote, "--cwd must be absolute on a remote host");
        std::env::current_dir()?.join(path)
    };
    ensure!(
        path.to_str()
            .is_some_and(|p| !p.chars().any(char::is_control)),
        "invalid --cwd path"
    );
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            part => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn full_id(id: &str) -> bool {
    id.strip_prefix("agt_")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        || (id.len() == 36 && uuid::Uuid::parse_str(id).is_ok())
}

async fn request(
    client: &mut Client,
    action: &str,
    args: Value,
    key: Option<&str>,
) -> Result<Value> {
    match key {
        Some(key) => client.request_keyed(action, args, key).await,
        None => client.request(action, args).await,
    }
}

fn validate(receipt: &Value, archive: bool) -> Result<()> {
    if archive {
        ensure!(
            receipt["agentId"].as_str().is_some_and(full_id)
                && receipt["status"] == "archived"
                && receipt["archivedAt"].is_string(),
            "host returned an invalid archive receipt"
        );
    } else {
        let ids = receipt["agentIds"]
            .as_array()
            .context("host returned an invalid stop receipt")?;
        ensure!(
            ids.iter().all(|id| id.as_str().is_some_and(full_id))
                && receipt["stoppedCount"].as_u64() == Some(ids.len() as u64)
                && receipt["stopped"].is_boolean(),
            "host returned an invalid stop receipt"
        );
    }
    Ok(())
}

fn print(receipt: &Value, archive: bool, format: Format) -> Result<()> {
    let mut out = io::stdout().lock();
    if format.quiet {
        if archive {
            writeln!(
                out,
                "{}",
                receipt["agentId"]
                    .as_str()
                    .context("missing archived agent ID")?
            )?;
        } else if let Some(ids) = receipt["agentIds"].as_array() {
            for id in ids {
                writeln!(out, "{}", id.as_str().context("missing stopped agent ID")?)?;
            }
        }
    } else if !matches!(format.output, Output::Table) {
        writeln!(out, "{}", structured(format.output, receipt))?;
    } else if archive {
        writeln!(out, "{:<37}  {:<9}  ARCHIVED AT", "AGENT ID", "STATUS")?;
        writeln!(
            out,
            "{:<37}  {:<9}  {}",
            receipt["agentId"].as_str().unwrap_or("-"),
            "archived",
            receipt["archivedAt"].as_str().unwrap_or("-")
        )?;
    } else {
        writeln!(out, "INTERRUPTED")?;
        writeln!(out, "{}", receipt["stoppedCount"])?;
    }
    Ok(())
}
