//! Project a scoped host annotation or thinking update into CLI output.
use crate::launch_scope::{Scope, valid_id};
use crate::output::{Output, structured};
use anyhow::{Context, Result, ensure};
use pilsner_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(clap::Args)]
pub(super) struct Update {
    /// Agent ID or a unique ID prefix.
    #[arg(value_parser = parse_agent_id)]
    id: String,
    #[command(flatten)]
    changes: Changes,
}

#[derive(clap::Args)]
#[group(required = true, multiple = true)]
struct Changes {
    /// Set a new agent name.
    #[arg(long, value_parser = parse_name)]
    name: Option<String>,
    /// Add or replace labels as key=value pairs. Repeat or separate with commas.
    #[arg(long = "label", value_parser = parse_labels)]
    labels: Vec<LabelPatch>,
    /// Set a thinking option. Update metadata in a separate command.
    #[arg(long, value_parser = parse_thinking, conflicts_with_all = ["name", "labels"])]
    thinking: Option<String>,
}

type Labels = BTreeMap<String, String>;

#[derive(Clone)]
struct LabelPatch(Labels);

fn parse_agent_id(raw: &str) -> Result<String, &'static str> {
    bounded_text(raw, 256, "invalid agent ID")
}

fn parse_name(raw: &str) -> Result<String, &'static str> {
    bounded_text(raw, 4096, "name must contain 1 to 4096 bytes of text")
}

fn parse_thinking(raw: &str) -> Result<String, &'static str> {
    bounded_text(
        raw,
        512,
        "thinking option must contain 1 to 512 bytes of text",
    )
}

fn bounded_text(raw: &str, max: usize, error: &'static str) -> Result<String, &'static str> {
    let value = raw.trim();
    valid_id(value, max).then(|| value.to_owned()).ok_or(error)
}

fn parse_labels(raw: &str) -> Result<LabelPatch, &'static str> {
    let mut labels = Labels::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (key, value) = item
            .split_once('=')
            .ok_or("labels must be in key=value format")?;
        let key = key.trim();
        if key.is_empty()
            || key.chars().any(char::is_control)
            || value.chars().any(char::is_control)
        {
            return Err("labels require a non-empty text key and a text value");
        }
        if key.to_ascii_lowercase().starts_with("paseo.") {
            return Err("reserved agent labels cannot be changed");
        }
        labels.insert(key.into(), value.into());
    }
    if labels.is_empty() {
        return Err("provide at least one label as key=value");
    }
    Ok(LabelPatch(labels))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    id: String,
    workspace_id: String,
    title: Option<String>,
    #[serde(default)]
    labels: Labels,
    #[serde(skip)]
    thinking_option_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Updated {
    agent_id: String,
    name: Option<String>,
    labels: String,
    thinking_option_id: Option<String>,
    notice_type: Option<String>,
    notice: Option<String>,
}

impl From<Snapshot> for Updated {
    fn from(agent: Snapshot) -> Self {
        let labels = if agent.labels.is_empty() {
            "-".into()
        } else {
            agent
                .labels
                .into_iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        Self {
            agent_id: agent.id,
            name: agent.title,
            labels,
            thinking_option_id: agent.thinking_option_id,
            notice_type: None,
            notice: None,
        }
    }
}

async fn snapshot(client: &mut Client, id: &str, workspace: Option<&str>) -> Result<Snapshot> {
    let mut query = json!({"agentId":id});
    if let Some(workspace) = workspace {
        query["workspaceId"] = json!(workspace);
    }
    let mut response = client.request("agent.status", query).await?;
    let raw = response["snapshot"].take();
    let thinking = raw
        .get("effectiveThinkingOptionId")
        .or_else(|| raw.get("thinkingOptionId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut agent: Snapshot =
        serde_json::from_value(raw).context("Host returned an invalid agent snapshot")?;
    agent.thinking_option_id = thinking;
    ensure!(
        valid_id(&agent.id, 256),
        "Host returned an invalid agent ID"
    );
    ensure!(
        workspace.is_none_or(|id| id == agent.workspace_id),
        "Agent is outside the current workspace"
    );
    Ok(agent)
}

pub(super) async fn execute(client: &mut Client, change: Update, cli: &crate::Cli) -> Result<()> {
    let changes = change.changes;
    let labels = changes
        .labels
        .into_iter()
        .flat_map(|patch| patch.0)
        .collect::<Labels>();
    ensure!(
        serde_json::to_vec(&labels)?.len() <= 64 * 1024,
        "labels exceed 64 KiB"
    );
    let scope = Scope::from_env()?;
    let resolved = crate::directory::workspace(
        client,
        scope.clone(),
        cli.host.is_some(),
        tokio::time::Instant::now() + std::time::Duration::from_secs(60),
    )
    .await?;
    let workspace = resolved.as_deref();
    let agent = snapshot(client, &change.id, workspace).await?;
    // Metadata updates take the exact ID returned by the scoped lookup.
    let mut args = json!({"agentId":agent.id});
    if let Some(thinking) = changes.thinking {
        args["settings"] = json!({"thinkingOptionId":thinking});
        if let Some(workspace) = workspace {
            args["workspaceId"] = json!(workspace);
        }
        if let Some(caller) = scope.agent {
            args["callerAgentId"] = json!(caller);
        }
    } else {
        if let Some(name) = changes.name {
            args["name"] = json!(name);
        }
        if !labels.is_empty() {
            args["labels"] = json!(labels);
        }
    }
    let answer = match cli.key.as_deref() {
        Some(key) => client.request_keyed("agent.update", args, key).await?,
        None => client.request("agent.update", args).await?,
    };
    ensure!(answer["success"] == true, "Host did not confirm the update");
    let updated = snapshot(client, &agent.id, workspace)
        .await
        .context("Host accepted the update but could not return the updated agent")?;
    ensure!(
        updated.id == agent.id,
        "Host returned a different agent after the update"
    );
    let updated = Updated::from(updated);
    if cli.quiet {
        println!("{}", updated.agent_id);
    } else if !matches!(cli.output(), Output::Table) {
        println!("{}", structured(cli.output(), &json!(updated)));
    } else {
        println!("AGENT ID     NAME  LABELS  THINKING  NOTICE");
        println!(
            "{:<12}  {}  {}  {}  {}",
            display(&updated.agent_id),
            display(updated.name.as_deref().unwrap_or("-")),
            display(&updated.labels),
            display(updated.thinking_option_id.as_deref().unwrap_or("-")),
            display(updated.notice.as_deref().unwrap_or("-")),
        );
    }
    Ok(())
}

fn display(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
