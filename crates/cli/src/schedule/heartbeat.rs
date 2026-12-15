//! Agent-scoped heartbeat commands.
use super::{Output, duration, nonempty};
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use pilsner_client::Client;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Subcommand)]
pub(crate) enum Heartbeat {
    /// Create a recurring prompt for this agent.
    Create {
        /// Prompt to send.
        prompt: String,
        #[command(flatten)]
        cadence: Cron,
        /// Optional heartbeat name.
        #[arg(long)]
        name: Option<String>,
        /// Maximum number of runs.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        max_runs: Option<u32>,
        /// Time to live, such as 2h or 1d.
        #[arg(long)]
        expires_in: Option<String>,
    },
    /// Change the cron cadence of a heartbeat owned by this agent.
    Update {
        /// Heartbeat ID.
        id: String,
        #[command(flatten)]
        cadence: Cron,
    },
    /// Delete a heartbeat owned by this agent.
    Delete {
        /// Heartbeat ID.
        id: String,
    },
}

#[derive(Args)]
pub(crate) struct Cron {
    /// Five-field cron expression.
    #[arg(long)]
    cron: String,
    /// IANA time zone.
    #[arg(long)]
    timezone: Option<String>,
}

impl Cron {
    fn apply(self, args: &mut Value) -> Result<()> {
        args["cron"] = json!(nonempty(&self.cron, "--cron")?);
        if let Some(zone) = self
            .timezone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args["timezone"] = json!(zone);
        }
        Ok(())
    }
}

fn required_binding(var: &str) -> Result<String> {
    let message =
        || format!("Heartbeat commands must run inside a Pilsner agent; {var} is required");
    let value = std::env::var(var).with_context(message)?;
    let value = value.trim();
    ensure!(!value.is_empty(), "{}", message());
    Ok(value.to_owned())
}

pub(crate) async fn execute(
    client: &mut Client,
    command: Heartbeat,
    key: Option<String>,
    json_output: bool,
) -> Result<()> {
    let mut args = json!({
        "callerAgentId": required_binding("PILSNER_AGENT_ID")?,
        "workspaceId": required_binding("PILSNER_WORKSPACE_ID")?,
    });
    let (action, deleted_id) = match command {
        Heartbeat::Create {
            prompt,
            cadence,
            name,
            max_runs,
            expires_in,
        } => {
            args["prompt"] = json!(nonempty(&prompt, "Heartbeat prompt")?);
            cadence.apply(&mut args)?;
            if let Some(name) = name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                args["name"] = json!(name);
            }
            if let Some(max_runs) = max_runs {
                args["maxRuns"] = json!(max_runs);
            }
            if let Some(expires) = &expires_in {
                args["expiresIn"] = json!(duration(expires)?);
            }
            ("schedule.tools.create-heartbeat", None)
        }
        Heartbeat::Update { id, cadence } => {
            args["scheduleId"] = json!(nonempty(&id, "Heartbeat ID")?);
            cadence.apply(&mut args)?;
            ("schedule.tools.update-heartbeat", None)
        }
        Heartbeat::Delete { id } => {
            let id = nonempty(&id, "Heartbeat ID")?.to_owned();
            args["scheduleId"] = json!(id);
            ("schedule.tools.delete-heartbeat", Some(id))
        }
    };
    let key = key.unwrap_or_else(|| Uuid::new_v4().to_string());
    ensure!(!key.trim().is_empty(), "--key cannot be empty");
    let result = client.request_keyed(action, args, &key).await?;
    if let Some(id) = deleted_id {
        ensure!(
            result["success"] == true,
            "Heartbeat deletion was not confirmed"
        );
        Output::Deleted.print(json!(id), json_output)
    } else {
        ensure!(result["id"].is_string(), "Missing heartbeat summary");
        Output::Row.print(result, json_output)
    }
}
