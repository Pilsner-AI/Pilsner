//! Inspect the resolved agent snapshot; keep the legacy raw record opt-in.
use crate::{
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use pilsner_client::Client;
use serde_json::{Value, json};
use std::{
    fmt,
    io::{self, IsTerminal, Write},
    path::Path,
    time::Duration,
};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

#[derive(Args)]
pub(super) struct Inspect {
    /// Agent ID or unique prefix.
    id: String,
    /// Omit table headers.
    #[arg(long)]
    no_headers: bool,
    /// Disable colored status in the table.
    #[arg(long)]
    no_color: bool,
}

#[derive(Debug)]
pub(super) struct InspectError {
    pub(super) code: &'static str,
    message: String,
}

impl fmt::Display for InspectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for InspectError {}

fn failure(code: &'static str, message: impl Into<String>) -> anyhow::Error {
    InspectError {
        code,
        message: message.into(),
    }
    .into()
}

fn render_error(error: anyhow::Error, output: Output) -> anyhow::Error {
    if matches!(output, Output::Table) {
        return error;
    }
    let code = error
        .downcast_ref::<InspectError>()
        .map_or("INSPECT_FAILED", |e| e.code);
    RenderedError(structured(
        output,
        &json!({"error":{"code":code,"message":error.to_string()}}),
    ))
    .into()
}

pub(super) struct Format {
    pub output: Output,
    pub quiet: bool,
    pub raw_json: bool,
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    options: Inspect,
    format: Format,
    key: Option<&str>,
) -> Result<()> {
    run(home, host, &options, &format, key)
        .await
        .map_err(|e| render_error(e, format.output))
}

async fn run(
    home: &Path,
    host: Option<&str>,
    options: &Inspect,
    format: &Format,
    key: Option<&str>,
) -> Result<()> {
    let target = options.id.trim();
    if !valid_id(target, 256) {
        return Err(failure(
            "MISSING_AGENT_ID",
            "A valid agent ID or prefix is required",
        ));
    }
    let scope = Scope::from_env()?;
    let mut client = crate::connect(home, host).await?;
    let result = collect(&mut client, target, scope, host.is_some(), format, key).await;
    let _ = client.close().await;
    let view = result?;
    let mut out = io::stdout().lock();
    if format.quiet {
        writeln!(
            out,
            "{}",
            view["Id"].as_str().context("host returned no agent ID")?
        )?;
    } else if matches!(format.output, Output::Table) {
        table(&mut out, &view, options)?;
    } else {
        writeln!(out, "{}", structured(format.output, &view))?;
    }
    Ok(())
}

async fn collect(
    client: &mut Client,
    target: &str,
    scope: Scope,
    remote: bool,
    format: &Format,
    key: Option<&str>,
) -> Result<Value> {
    let pilsner = client.info["features"]["pilsnerProjection"] == true;
    let mut workspace = scope.workspace;
    let deadline = Instant::now() + Duration::from_secs(60);
    if workspace.is_some() || scope.agent.is_some() {
        match std::env::var("PILSNER_AGENT_SERVER_ID") {
            Ok(server) => ensure!(
                client.info["serverId"] == server,
                "launch workspace belongs to a different host"
            ),
            Err(std::env::VarError::NotPresent) => ensure!(
                !remote,
                "cannot verify the launch workspace on a remote host"
            ),
            Err(_) => {
                return Err(failure(
                    "INSPECT_FAILED",
                    "invalid PILSNER_AGENT_SERVER_ID launch scope",
                ));
            }
        }
        if let Some(caller) = &scope.agent {
            let entry = snapshot(client, deadline, caller, workspace.as_deref(), pilsner).await?;
            ensure!(
                entry["id"] == *caller,
                "host did not return the exact launch agent"
            );
            workspace = Some(
                entry["workspaceId"]
                    .as_str()
                    .filter(|id| valid_id(id, 256))
                    .context("launch agent has no workspace")?
                    .to_owned(),
            );
        }
    }

    let entry = snapshot(client, deadline, target, workspace.as_deref(), pilsner).await?;
    let id = entry["id"].as_str().context("host returned no agent ID")?;
    if format.raw_json && !format.quiet {
        ensure!(
            pilsner,
            "legacy raw JSON inspection requires a Pilsner host; use --format json"
        );
        let args = json!({"id":id});
        let raw = match key {
            Some(key) => client.request_keyed("agent.get", args, key).await,
            None => client.request("agent.get", args).await,
        }
        .map_err(|e| lookup_error(&e.to_string(), target))?;
        ensure!(raw["id"] == id, "host did not return the resolved agent");
        return Ok(raw);
    }
    Ok(project(&entry))
}

fn lookup_error(message: &str, target: &str) -> anyhow::Error {
    let message = message.to_ascii_lowercase();
    if message.contains("ambiguous") {
        failure(
            "AMBIGUOUS_AGENT_ID",
            "Agent ID prefix is ambiguous. Pass a longer prefix or the full agent ID.",
        )
    } else if message.contains("agent not found") || message.contains("unknown agent") {
        failure("AGENT_NOT_FOUND", format!("Agent not found: {target}"))
    } else {
        // The provider or a policy adapter may put native details in its rejection.
        failure("INSPECT_FAILED", "Host could not inspect the agent.")
    }
}

pub(super) async fn snapshot(
    client: &mut Client,
    deadline: Instant,
    target: &str,
    workspace: Option<&str>,
    pilsner: bool,
) -> Result<Value> {
    let entry = if pilsner {
        let mut args = json!({"agentId":target});
        if let Some(workspace) = workspace {
            args["workspaceId"] = json!(workspace);
        }
        timeout_at(deadline, client.request("agent.status", args))
            .await
            .context("agent inspection timed out")?
            .map_err(|e| lookup_error(&e.to_string(), target))?["snapshot"]
            .take()
    } else {
        let id = Uuid::new_v4().to_string();
        timeout_at(deadline, async {
            client
                .send_session(json!({"type":"fetch_agent_request","agentId":target,"requestId":id}))
                .await?;
            loop {
                let mut frame = client.recv().await?;
                if frame["type"] != "session" || frame["message"]["payload"]["requestId"] != id {
                    continue;
                }
                let message = &mut frame["message"];
                let payload = &message["payload"];
                match message["type"].as_str() {
                    Some("error" | "rpc_error") => {
                        let message = payload["error"]
                            .as_str()
                            .or(payload["message"].as_str())
                            .unwrap_or_default();
                        return Err(lookup_error(message, target));
                    }
                    Some("fetch_agent_response") => {
                        if let Some(error) = payload["error"].as_str() {
                            return Err(lookup_error(error, target));
                        }
                        return Ok(message["payload"]["agent"].take());
                    }
                    _ => {}
                }
            }
        })
        .await
        .context("agent inspection timed out")??
    };

    let matches = entry["id"].as_str().is_some_and(|id| {
        valid_id(id, 256)
            && id
                .to_ascii_lowercase()
                .starts_with(&target.to_ascii_lowercase())
    });
    if !matches || workspace.is_some_and(|id| entry["workspaceId"] != id) {
        return Err(failure(
            "AGENT_NOT_FOUND",
            format!("Agent not found: {target}"),
        ));
    }
    Ok(entry)
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn display_model(entry: &Value) -> Option<&str> {
    fn trim(value: &Value) -> Option<&str> {
        // Match JavaScript's trim: it includes BOM but excludes NEXT LINE.
        value
            .as_str()
            .map(|text| {
                text.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
            })
            .filter(|text| !text.is_empty())
    }

    trim(&entry["runtimeInfo"]["model"])
        .or_else(|| trim(&entry["model"]).filter(|model| !model.eq_ignore_ascii_case("default")))
}

fn text<'a>(value: &'a Value, default: &'a str) -> &'a str {
    value.as_str().unwrap_or(default)
}

fn token(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 256
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
    })
}

fn project(entry: &Value) -> Value {
    let model = display_model(entry);
    let thinking = if let Some(effective) = entry.get("effectiveThinkingOptionId") {
        nonempty(effective)
    } else {
        nonempty(
            entry["runtimeInfo"]
                .get("thinkingOptionId")
                .unwrap_or(&entry["thinkingOptionId"]),
        )
    };
    let usage = entry["lastUsage"].is_object().then(|| {
        let usage = &entry["lastUsage"];
        let number = |key: &str| {
            usage
                .get(key)
                .filter(|v| v.is_number())
                .cloned()
                .unwrap_or(json!(0))
        };
        json!({"InputTokens":number("inputTokens"),"OutputTokens":number("outputTokens"),
            "CachedTokens":number("cachedInputTokens"),"CostUsd":number("totalCostUsd")})
    });
    let caps = entry["capabilities"].is_object().then(|| {
        let caps = &entry["capabilities"];
        json!({
            "Streaming":caps["supportsStreaming"]==true,
            "Persistence":caps["supportsSessionPersistence"]==true,
            "DynamicModes":caps["supportsDynamicModes"]==true,
            "McpServers":caps["supportsMcpServers"]==true,
        })
    });
    let modes = entry["availableModes"].as_array().map(|modes| {
        modes
            .iter()
            .filter_map(|mode| {
                Some(json!({"id":mode["id"].as_str()?,"label":mode["label"].as_str()?}))
            })
            .collect::<Vec<_>>()
    });
    let pending = entry["pendingPermissions"].as_array().into_iter().flatten()
        .filter_map(|permission| Some(json!({"id":token(&permission["id"])?, "tool":token(&permission["name"]).unwrap_or("unknown")})))
        .collect::<Vec<_>>();
    json!({
        "Id":entry["id"], "Name":text(&entry["title"], "-"), "Provider":text(&entry["provider"], "-"),
        "Model":model.unwrap_or("-"), "Thinking":thinking.unwrap_or("auto"), "Status":text(&entry["status"], "-"),
        "Archived":entry["archivedAt"].is_string(), "ArchivedAt":entry["archivedAt"].as_str(),
        "Mode":text(&entry["currentModeId"],"default"), "Cwd":text(&entry["cwd"],"-"),
        "CreatedAt":text(&entry["createdAt"],"-"), "UpdatedAt":text(&entry["updatedAt"],"-"),
        "LastUsage":usage, "Capabilities":caps, "AvailableModes":modes, "PendingPermissions":pending,
        "Worktree":entry["labels"]["paseo.worktree"].as_str(),
        "ParentAgentId":entry["labels"]["paseo.parent-agent-id"].as_str().or(entry["parentId"].as_str()),
    })
}

fn summary(values: &Value, key: &str, label: &str) -> String {
    values
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| format!("{} ({})", text(&v[key], "-"), text(&v[label], "-")))
        .collect::<Vec<_>>()
        .join(", ")
}

fn cost(value: &Value) -> String {
    let usd = value.as_f64().unwrap_or_default();
    if usd > 0.0 && usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

fn table(out: &mut io::StdoutLock<'_>, item: &Value, options: &Inspect) -> Result<()> {
    let mut rows = [
        "Id",
        "Name",
        "Provider",
        "Model",
        "Thinking",
        "Status",
        "Archived",
        "ArchivedAt",
        "Mode",
        "Cwd",
        "CreatedAt",
        "UpdatedAt",
    ]
    .into_iter()
    .map(|key| {
        let value = &item[key];
        let mut display = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
        if key == "Cwd"
            && let Some(home) = std::env::home_dir()
            && let Ok(relative) = Path::new(&display).strip_prefix(home)
        {
            display = if relative.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", relative.display())
            };
        }
        (key, display)
    })
    .collect::<Vec<_>>();
    if let Some(usage) = item.get("LastUsage").filter(|v| v.is_object()) {
        rows.push((
            "LastUsage",
            format!(
                "InputTokens: {}, OutputTokens: {}, CachedTokens: {}, CostUsd: {}",
                usage["InputTokens"],
                usage["OutputTokens"],
                usage["CachedTokens"],
                cost(&usage["CostUsd"])
            ),
        ));
    }
    if let Some(caps) = item.get("Capabilities").filter(|v| v.is_object()) {
        rows.push((
            "Capabilities",
            format!(
                "Streaming: {}, Persistence: {}, DynamicModes: {}, McpServers: {}",
                caps["Streaming"], caps["Persistence"], caps["DynamicModes"], caps["McpServers"]
            ),
        ));
    }
    let modes = summary(&item["AvailableModes"], "id", "label");
    if !modes.is_empty() {
        rows.push(("AvailableModes", modes));
    }
    let pending = summary(&item["PendingPermissions"], "id", "tool");
    rows.push((
        "PendingPermissions",
        if pending.is_empty() {
            "[]".into()
        } else {
            pending
        },
    ));
    rows.push(("Worktree", text(&item["Worktree"], "null").into()));
    rows.push(("ParentAgentId", text(&item["ParentAgentId"], "null").into()));
    let width = rows.iter().map(|(key, _)| key.len()).max().unwrap_or(3);
    if !options.no_headers {
        writeln!(out, "{:<width$}  VALUE", "KEY")?;
    }
    let color = !options.no_color && out.is_terminal() && std::env::var_os("NO_COLOR").is_none();
    for (key, value) in rows {
        let display: String = value
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let code = match (color, key, display.as_str()) {
            (true, "Status", "running") => Some(32),
            (true, "Status", "idle") => Some(33),
            (true, "Status", "error") => Some(31),
            _ => None,
        };
        if let Some(code) = code {
            writeln!(out, "{key:<width$}  \x1b[{code}m{display}\x1b[0m")?;
        } else {
            writeln!(out, "{key:<width$}  {display}")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_model_prefers_runtime_and_filters_only_the_saved_default() {
        for (snapshot, expected) in [
            (
                json!({"runtimeInfo":{"model":" \t runtime/id\u{feff} "},"model":"saved"}),
                Some("runtime/id"),
            ),
            (
                json!({"runtimeInfo":{"model":" default "},"model":"saved"}),
                Some("default"),
            ),
            (
                json!({"runtimeInfo":{"model":" \u{feff}\n"},"model":" saved/id "}),
                Some("saved/id"),
            ),
            (json!({"model":" \u{feff}DeFaUlT\t "}), None),
            (
                json!({"runtimeInfo":{"model":null},"model":"\u{85}model\u{85}"}),
                Some("\u{85}model\u{85}"),
            ),
            (json!({}), None),
        ] {
            assert_eq!(display_model(&snapshot), expected, "{snapshot}");
        }
    }
}
