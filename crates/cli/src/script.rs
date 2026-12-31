//! Manage scripts configured in a workspace.
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use pilsner_client::Client;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum Script {
    /// List configured workspace scripts.
    #[command(visible_alias = "list")]
    Ls(Workspace),
    /// Start a configured workspace script.
    Start {
        name: String,
        #[command(flatten)]
        workspace: Workspace,
    },
    /// Check or wait for the result of an exact script run.
    Wait {
        name: String,
        /// The terminal ID returned by script start or list.
        terminal_id: String,
        /// Maximum wait (0 for a snapshot).
        #[arg(long, default_value_t = 5_000, value_parser = clap::value_parser!(u64).range(0..=5_000))]
        timeout_ms: u64,
        #[command(flatten)]
        workspace: Workspace,
    },
    /// Stop a running workspace script.
    Stop {
        name: String,
        #[command(flatten)]
        workspace: Workspace,
    },
}

#[derive(Args)]
pub(crate) struct Workspace {
    /// Workspace directory (default: current directory for a local host).
    #[arg(long)]
    cwd: Option<PathBuf>,
    /// Select a workspace by its ID, overriding --cwd.
    #[arg(long)]
    workspace: Option<String>,
}

impl Workspace {
    async fn resolve(self, client: &mut Client, remote: bool) -> Result<String> {
        if let Some(id) = self.workspace {
            ensure!(!id.trim().is_empty(), "--workspace cannot be empty");
            return Ok(id.trim().to_owned());
        }
        ensure!(
            !remote || self.cwd.is_some(),
            "Specify --cwd or --workspace to select a workspace on the remote host"
        );
        ensure!(
            self.cwd
                .as_ref()
                .is_none_or(|path| !path.as_os_str().is_empty()),
            "--cwd cannot be empty"
        );
        let cwd = crate::path_arg(self.cwd, remote)?;
        let records = client
            .request("workspace.list", json!({"archived": false}))
            .await?;
        find_workspace(&records, &cwd)
    }
}

fn find_workspace(records: &Value, cwd: &str) -> Result<String> {
    let rows = records
        .as_array()
        .context("Host returned an invalid workspace list")?;
    let mut matches = rows.iter().filter(|row| row["cwd"].as_str() == Some(cwd));
    let row = matches.next().with_context(|| {
        format!("No active workspace found for {cwd}. Open the directory in Pilsner or pass --workspace <workspace-id>.")
    })?;
    ensure!(
        matches.next().is_none(),
        "Multiple workspaces use {cwd}. Pass --workspace <workspace-id> to select one."
    );
    row["id"]
        .as_str()
        .map(str::to_owned)
        .context("Workspace is missing its ID")
}

pub(crate) async fn execute(
    client: &mut Client,
    command: Script,
    remote: bool,
    key: Option<String>,
    json_output: bool,
) -> Result<()> {
    ensure!(
        client.info["features"]["workspaceScriptManagement"] == true,
        "Update the host to use workspace script management."
    );
    let (action, workspace, name) = match command {
        Script::Ls(workspace) => ("script.list", workspace, None),
        Script::Start { name, workspace } => ("script.start", workspace, Some(name)),
        Script::Stop { name, workspace } => ("script.stop", workspace, Some(name)),
        Script::Wait {
            name,
            terminal_id,
            timeout_ms,
            workspace,
        } => {
            ensure!(
                client.info["features"]["workspaceScriptWait"] == true,
                "Update the host to use exact workspace script results."
            );
            ensure!(!name.trim().is_empty(), "Script name cannot be empty");
            let workspace = workspace.resolve(client, remote).await?;
            let reply = client
                .request(
                    "script.wait",
                    json!({
                        "workspaceId":workspace, "scriptName":name, "terminalId":terminal_id,
                        "timeoutMs":timeout_ms
                    }),
                )
                .await?;
            ensure!(
                reply["workspaceId"] == workspace
                    && reply["scriptName"] == name
                    && reply["terminalId"] == terminal_id,
                "Host returned a different script run"
            );
            return print_wait(&reply, json_output);
        }
    };
    let workspace = workspace.resolve(client, remote).await?;
    let mut args = json!({"workspaceId": workspace});
    if let Some(name) = &name {
        ensure!(!name.trim().is_empty(), "Script name cannot be empty");
        args["scriptName"] = json!(name);
    }
    let reply = match (name.is_some(), key.as_deref()) {
        (true, Some(key)) => {
            ensure!(!key.trim().is_empty(), "--key cannot be empty");
            client.request_keyed(action, args, key).await?
        }
        _ => client.request(action, args).await?,
    };
    if let Some(error) = reply["error"]
        .as_str()
        .or_else(|| reply["config"]["error"].as_str())
    {
        anyhow::bail!("{error}");
    }

    let rows = if let Some(name) = name {
        let row = &reply["script"];
        ensure!(
            row["scriptName"] == name,
            "Script '{name}' did not return status metadata"
        );
        std::slice::from_ref(row)
    } else {
        reply["scripts"]
            .as_array()
            .context("Host returned an invalid script list")?
    };
    if json_output {
        if action == "script.list" {
            println!("{}", reply["scripts"]);
        } else {
            println!("{}", reply["script"]);
        }
    } else {
        print_table(rows);
    }
    Ok(())
}

fn script_columns(script: &Value) -> [String; 8] {
    let cell = |key: &str| match &script[key] {
        Value::String(value) => value.replace(['\t', '\r', '\n'], " "),
        Value::Number(value) => value.to_string(),
        _ => "-".into(),
    };
    let local_url = if script["type"] == "service" && script["lifecycle"] == "running" {
        script["port"]
            .as_u64()
            .map(|port| format!("http://localhost:{port}"))
    } else {
        None
    };
    let tunnel = script["tunnel"]["url"]
        .as_str()
        .or_else(|| script["tunnel"]["state"].as_str())
        .or_else(|| script["publicProxyUrl"].as_str())
        .unwrap_or("-");
    [
        cell("scriptName"),
        cell("type"),
        cell("lifecycle"),
        cell("health"),
        cell("port"),
        local_url.unwrap_or_else(|| "-".into()),
        tunnel.replace(['\t', '\r', '\n'], " "),
        cell("terminalId"),
    ]
}

fn print_table(scripts: &[Value]) {
    let header = [
        "NAME",
        "TYPE",
        "LIFECYCLE",
        "HEALTH",
        "PORT",
        "LOCAL URL",
        "TUNNEL",
        "TERMINAL",
    ]
    .map(str::to_owned);
    let mut widths = header.each_ref().map(|text| text.chars().count());
    let rows: Vec<_> = scripts.iter().map(script_columns).collect();
    for row in &rows {
        for (width, value) in widths.iter_mut().zip(row) {
            *width = (*width).max(value.chars().count());
        }
    }
    for row in std::iter::once(&header).chain(&rows) {
        for (index, (value, width)) in row.iter().zip(widths).enumerate() {
            if index == widths.len() - 1 {
                println!("{value}");
            } else {
                print!("{value:<width$}  ");
            }
        }
    }
}

fn print_wait(reply: &Value, json_output: bool) -> Result<()> {
    let result = &reply["result"];
    let status = match result["status"].as_str() {
        Some("pending") => "Still running".into(),
        Some("timeout") => "Timed out while waiting; still running".into(),
        Some("exited") => format!(
            "Exited with code {}",
            result["exitCode"].as_u64().context("missing exit code")?
        ),
        Some("signaled") => format!(
            "Terminated by signal: {}",
            result["signal"].as_str().context("missing signal")?
        ),
        Some("unavailable") => format!(
            "Result unavailable: {}",
            result["reason"].as_str().context("missing reason")?
        ),
        _ => anyhow::bail!("Host returned an invalid script result"),
    };
    if json_output {
        println!("{reply}");
    } else {
        println!("{status}");
    }
    Ok(())
}
