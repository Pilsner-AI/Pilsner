//! List and change modes through the host's scoped agent operations.
use anyhow::{Context, Result, bail, ensure};
use pilsner_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::env::{VarError, var};

#[derive(clap::Args)]
pub(super) struct Mode {
    /// Agent ID or a unique ID prefix.
    id: String,
    /// Mode argument required unless --list is specified.
    #[arg(required_unless_present = "list", value_parser = mode_id)]
    mode: Option<String>,
    /// List the modes available to the agent.
    #[arg(long)]
    list: bool,
}

fn mode_id(input: &str) -> Result<String, &'static str> {
    let mode = input.trim();
    if mode.is_empty() || mode.len() > 512 || mode.chars().any(char::is_control) {
        return Err("invalid mode ID");
    }
    Ok(mode.to_owned())
}

fn binding(key: &str) -> Result<Option<String>> {
    match var(key) {
        Ok(value) => {
            ensure!(
                !value.is_empty()
                    && value.len() <= 256
                    && value.trim() == value
                    && !value.chars().any(char::is_control),
                "invalid {key} mode scope"
            );
            Ok(Some(value))
        }
        Err(VarError::NotPresent) => Ok(None),
        Err(_) => bail!("invalid {key} mode scope"),
    }
}

#[derive(Deserialize, Serialize)]
struct AvailableMode {
    id: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

fn display(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

pub(super) async fn execute(
    client: &mut Client,
    options: Mode,
    json_output: bool,
    key: Option<&str>,
) -> Result<()> {
    let workspace = binding("PILSNER_WORKSPACE_ID")?;
    let caller = binding("PILSNER_AGENT_ID")?;
    let status = client
        .request("agent.status", json!({"agentId":options.id}))
        .await?;
    let snapshot = &status["snapshot"];
    let id = snapshot["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("Host returned an invalid agent snapshot")?;
    if let Some(workspace) = &workspace {
        ensure!(
            snapshot["workspaceId"].as_str() == Some(workspace.as_str()),
            "Agent is outside the current workspace"
        );
    }
    if options.list {
        let modes: Vec<AvailableMode> = if snapshot["availableModes"].is_null() {
            Vec::new()
        } else {
            serde_json::from_value(snapshot["availableModes"].clone())
                .context("Host returned an invalid mode list")?
        };
        if json_output {
            println!("{}", serde_json::to_string(&modes)?);
        } else {
            println!("{:<15}  {:<25}  DESCRIPTION", "MODE", "LABEL");
            for mode in modes {
                println!(
                    "{:<15}  {:<25}  {}",
                    display(&mode.id),
                    display(&mode.label),
                    display(mode.description.as_deref().unwrap_or_default()),
                );
            }
        }
        return Ok(());
    }

    let mode = options
        .mode
        .context("Mode argument required unless --list is specified")?;
    let mut args = json!({"agentId":id, "settings":{"modeId":mode}});
    if let Some(workspace) = workspace {
        args["workspaceId"] = json!(workspace);
    }
    if let Some(caller) = caller {
        args["callerAgentId"] = json!(caller);
    }
    let result: Value = match key {
        Some(key) => client.request_keyed("agent.update", args, key).await?,
        None => client.request("agent.update", args).await?,
    };
    ensure!(
        result["success"] == true,
        "Host did not confirm the mode change"
    );
    let short_id: String = id.chars().take(7).collect();
    if json_output {
        println!("{}", json!({"agentId":short_id,"mode":mode}));
    } else {
        println!("{:<12}  MODE", "AGENT ID");
        println!("{:<12}  {}", display(&short_id), display(&mode));
    }
    Ok(())
}
