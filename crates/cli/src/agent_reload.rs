use crate::{
    agent_lifecycle::Format,
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
};

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    selector: &str,
    format: Format,
    key: Option<&str>,
) -> Result<()> {
    let selector = selector.trim();
    if !valid_id(selector, 256) {
        return Err(failure(
            format.output,
            "MISSING_AGENT_ID",
            "A valid agent ID, prefix, or name is required",
            Some("Usage: pilsner agent reload <id-or-name>"),
        ));
    }
    let scope = Scope::from_env().map_err(|error| rejected(format.output, &error))?;
    let mut client = crate::connect(home, host)
        .await
        .map_err(|error| rejected(format.output, &error))?;
    let result = async {
        scope.verify_host(&client.info, host.is_some())?;
        let args = scope.request(json!({"id":selector}));
        match key {
            Some(key) => client.request_keyed("agent.reload", args, key).await,
            None => client.request("agent.reload", args).await,
        }
    }
    .await;
    let _ = client.close().await;
    let receipt = result.map_err(|error| rejected(format.output, &error))?;
    let (agent_id, timeline_size) = fields(&receipt).ok_or_else(|| {
        failure(
            format.output,
            "RELOAD_FAILED",
            "The host returned an invalid agent reload receipt.",
            None,
        )
    })?;
    let mut out = io::stdout().lock();
    if format.quiet {
        writeln!(out, "{agent_id}")?;
    } else if matches!(format.output, Output::Table) {
        writeln!(out, "{:<37}  {:<9}  TIMELINE", "AGENT ID", "STATUS")?;
        writeln!(out, "{agent_id:<37}  {:<9}  {timeline_size}", "reloaded")?;
    } else {
        let value = json!({"agentId":agent_id,"status":"reloaded","timelineSize":timeline_size});
        writeln!(out, "{}", structured(format.output, &value))?;
    }
    Ok(())
}

fn fields(receipt: &Value) -> Option<(&str, u64)> {
    let id = receipt["agentId"].as_str().filter(|id| valid_id(id, 256))?;
    let timeline = receipt["timelineSize"].as_u64()?;
    (receipt["status"] == "reloaded").then_some((id, timeline))
}

fn rejected(output: Output, error: &anyhow::Error) -> anyhow::Error {
    let message = error.to_string();
    let lower = message.to_ascii_lowercase();
    let (code, message, details) = if lower.contains("ambiguous") {
        (
            "AMBIGUOUS_AGENT_ID",
            "Agent ID or name is ambiguous. Pass the full agent ID.".to_owned(),
            None,
        )
    } else if lower.contains("agent not found") || lower.contains("unknown agent") {
        (
            "AGENT_NOT_FOUND",
            "Agent not found.".to_owned(),
            Some("Use pilsner ls to list available agents"),
        )
    } else if message.len() <= 512 && !message.chars().any(char::is_control) {
        (
            "RELOAD_FAILED",
            format!("Failed to reload agent: {message}"),
            None,
        )
    } else {
        ("RELOAD_FAILED", "Failed to reload agent.".to_owned(), None)
    };
    failure(output, code, &message, details)
}

fn failure(output: Output, code: &str, message: &str, details: Option<&str>) -> anyhow::Error {
    if matches!(output, Output::Table) {
        return match details {
            Some(details) => anyhow!("{message}\n{details}"),
            None => anyhow!("{message}"),
        };
    }
    let mut result = json!({"error":{"code":code,"message":message}});
    if let Some(details) = details {
        result["error"]["details"] = json!(details);
    }
    RenderedError(structured(output, &result)).into()
}
