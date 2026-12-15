//! Recurring schedules over the authenticated graphical session protocol.
pub(super) mod heartbeat;
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use pilsner_client::Client;
use serde_json::{Map, Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum Schedule {
    /// Create a recurring schedule.
    Create(Create),
    /// List schedules that start new agents.
    #[command(visible_alias = "list")]
    Ls {
        /// Include schedules targeting existing agents.
        #[arg(long)]
        all: bool,
    },
    /// Inspect a schedule and its run history.
    Inspect { id: String },
    /// Show recent run logs.
    Logs { id: String },
    /// Pause a schedule.
    Pause { id: String },
    /// Resume a paused schedule.
    Resume { id: String },
    /// Permanently delete a schedule.
    Delete { id: String },
    /// Trigger a run without changing the schedule's cadence.
    RunOnce { id: String },
    /// Update an existing schedule in place.
    Update(Update),
}

#[derive(Args)]
pub(super) struct Create {
    /// Prompt to run on the schedule.
    prompt: String,
    #[command(flatten)]
    cadence: Cadence,
    #[command(flatten)]
    agent: Agent,
    #[arg(long)]
    name: Option<String>,
    #[arg(long, hide = true)]
    target: Option<String>,
    /// Fire one immediate run on creation.
    #[arg(long)]
    run_now: bool,
    /// Maximum number of runs.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    max_runs: Option<u32>,
    /// Time to live, such as 2h or 1d.
    #[arg(long)]
    expires_in: Option<String>,
}

#[derive(Args)]
pub(super) struct Update {
    id: String,
    #[command(flatten)]
    cadence: Cadence,
    #[command(flatten)]
    agent: Agent,
    /// Replace the name; an empty value clears it.
    #[arg(long)]
    name: Option<String>,
    /// Replace the schedule prompt.
    #[arg(long)]
    prompt: Option<String>,
    /// Set the model, independently of the provider.
    #[arg(long)]
    model: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    max_runs: Option<u32>,
    /// Remove the run limit.
    #[arg(long, conflicts_with = "max_runs")]
    no_max_runs: bool,
    /// Set time to live relative to this edit.
    #[arg(long)]
    expires_in: Option<String>,
    /// Remove the expiration.
    #[arg(long, conflicts_with = "expires_in")]
    no_expires_in: bool,
}

#[derive(Args)]
struct Cadence {
    /// Cron-compatible interval, such as 5m, 1h, or 1d.
    #[arg(long, conflicts_with = "cron")]
    every: Option<String>,
    /// Five-field cron expression.
    #[arg(long)]
    cron: Option<String>,
    /// IANA time zone for a cron expression.
    #[arg(long, requires = "cron")]
    timezone: Option<String>,
}

#[derive(Args)]
struct Agent {
    /// Provider, or provider/model.
    #[arg(long)]
    provider: Option<String>,
    /// Provider-specific mode.
    #[arg(long)]
    mode: Option<String>,
    /// Thinking option ID for new-agent runs.
    #[arg(long)]
    thinking: Option<String>,
    /// Working directory for runs.
    #[arg(long)]
    cwd: Option<String>,
    /// Run in the registered directory or a separate Git worktree.
    #[arg(long, value_parser = ["local", "worktree"])]
    isolation: Option<String>,
    /// Archive each run's workspace and agent when the run ends.
    #[arg(long)]
    archive_on_finish: bool,
    /// Keep each run's workspace and agent active.
    #[arg(long, conflicts_with = "archive_on_finish")]
    no_archive_on_finish: bool,
}

type Fields = Map<String, Value>;

fn nonempty<'a>(value: &'a str, name: &str) -> Result<&'a str> {
    let trimmed = value.trim();
    ensure!(!trimmed.is_empty(), "{name} cannot be empty");
    Ok(trimmed)
}

fn duration(value: &str) -> Result<&str> {
    let trimmed = value.trim();
    let mut parts = trimmed.split_inclusive(|ch: char| !ch.is_ascii_digit());
    let quantity = |s: &str| !s.is_empty() && s.bytes().all(|byte| byte.is_ascii_digit());
    let valid = quantity(trimmed)
        || (!trimmed.is_empty()
            && parts.all(|part| {
                part.strip_suffix(['s', 'm', 'h', 'd'])
                    .is_some_and(quantity)
            }));
    ensure!(
        valid,
        "Invalid duration format: {value}. Use formats like: 5m, 30s, 1h, 2h30m, 1d"
    );
    Ok(trimmed)
}

impl Cadence {
    fn into_wire(self) -> Result<Option<Value>> {
        ensure!(
            self.every.is_none() || self.cron.is_none(),
            "Specify at most one of --every or --cron"
        );
        ensure!(
            self.timezone.is_none() || self.cron.is_some(),
            "--timezone can only be used with --cron"
        );
        if let Some(every) = self.every {
            let expression = pilsner_automation::interval_cron(duration(&every)?)?;
            return Ok(Some(json!({"type":"cron","expression":expression})));
        }
        let Some(cron) = self.cron else {
            return Ok(None);
        };
        let mut cadence = json!({"type":"cron","expression":nonempty(&cron, "--cron")?});
        if let Some(timezone) = self.timezone {
            cadence["timezone"] = json!(nonempty(&timezone, "--timezone")?);
        }
        Ok(Some(cadence))
    }
}

fn provider_model<'a>(
    provider: &'a str,
    model: Option<&'a str>,
) -> Result<(&'a str, Option<&'a str>)> {
    let provider = nonempty(provider, "--provider")?;
    if let Some((provider, embedded)) = provider.split_once('/') {
        let (provider, embedded) = (provider.trim(), embedded.trim());
        ensure!(
            !provider.is_empty() && !embedded.is_empty(),
            "Invalid --provider value; use provider or provider/model"
        );
        ensure!(
            model.is_none_or(|model| model == embedded),
            "Conflicting model values provided by --provider and --model"
        );
        Ok((provider, Some(embedded)))
    } else {
        Ok((provider, model))
    }
}

impl Agent {
    fn archive(&self) -> Option<bool> {
        if self.no_archive_on_finish {
            Some(false)
        } else {
            self.archive_on_finish.then_some(true)
        }
    }

    fn config(&self, model: Option<&str>, create: bool, remote: bool) -> Result<Fields> {
        let mut fields = Fields::new();
        let model = model.map(|model| nonempty(model, "--model")).transpose()?;
        let model = if let Some(provider) = &self.provider {
            let (provider, model) = provider_model(provider, model)?;
            fields.insert("provider".into(), json!(provider));
            model
        } else {
            ensure!(
                !create,
                "Provider is required; pass --provider <provider> or --provider <provider>/<model>"
            );
            model
        };
        if let Some(model) = model {
            fields.insert("model".into(), json!(model));
        }
        for (name, value) in [("modeId", &self.mode), ("thinkingOptionId", &self.thinking)] {
            if let Some(value) = value {
                let value = value.trim();
                if !value.is_empty() {
                    fields.insert(name.into(), json!(value));
                } else if !create {
                    fields.insert(name.into(), Value::Null);
                } else if name == "thinkingOptionId" {
                    bail!("--thinking cannot be empty");
                }
            }
        }
        if create || self.cwd.is_some() {
            let cwd = self
                .cwd
                .as_deref()
                .map(|cwd| nonempty(cwd, "--cwd"))
                .transpose()?;
            fields.insert(
                "cwd".into(),
                json!(crate::path_arg(cwd.map(PathBuf::from), remote)?),
            );
        }
        if let Some(isolation) = &self.isolation {
            fields.insert("isolation".into(), json!(isolation));
        }
        if let Some(archive) = self.archive() {
            fields.insert("archiveOnFinish".into(), json!(archive));
        }
        Ok(fields)
    }

    fn target(&self, target: Option<&str>, remote: bool) -> Result<Value> {
        ensure!(
            !remote
                || self
                    .cwd
                    .as_deref()
                    .is_some_and(|cwd| !cwd.trim().is_empty()),
            "--cwd is required when --host is specified"
        );
        let Some(target) = target
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "new-agent")
        else {
            return Ok(json!({"type":"new-agent","config":self.config(None, true, remote)?}));
        };
        ensure!(
            self.provider.is_none()
                && self.mode.is_none()
                && self.thinking.is_none()
                && self.isolation.is_none()
                && self.archive().is_none(),
            "--provider, --mode, --thinking, --isolation and archive options require a new-agent target"
        );
        let current;
        let (kind, id) = if target == "self" {
            current = std::env::var("PILSNER_AGENT_ID")
                .or_else(|_| std::env::var("PASEO_AGENT_ID"))
                .context("--target self requires running inside an agent")?;
            ("self", current.trim())
        } else {
            ("agent", target)
        };
        let id = Uuid::parse_str(id.strip_prefix("agt_").unwrap_or(id))
            .context("invalid schedule target agent ID")?;
        Ok(json!({"type":kind,"agentId":id}))
    }
}

impl Create {
    fn into_wire(self, remote: bool) -> Result<Value> {
        let mut fields = json!({
            "prompt":nonempty(&self.prompt, "Schedule prompt")?,
            "cadence":self.cadence.into_wire()?.context("Specify exactly one of --every or --cron")?,
            "target":self.agent.target(self.target.as_deref(), remote)?,
            "runOnCreate":self.run_now
        });
        if let Some(name) = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            fields["name"] = json!(name);
        }
        if let Some(max_runs) = self.max_runs {
            fields["maxRuns"] = json!(max_runs);
        }
        if let Some(expires) = self.expires_in {
            duration(&expires)?;
            fields["expiresIn"] = json!(expires);
        }
        Ok(fields)
    }
}

impl Update {
    fn into_wire(self, remote: bool) -> Result<Value> {
        let mut fields = Fields::new();
        let config = self.agent.config(self.model.as_deref(), false, remote)?;
        if let Some(cadence) = self.cadence.into_wire()? {
            fields.insert("cadence".into(), cadence);
        }
        if let Some(name) = &self.name {
            fields.insert(
                "name".into(),
                json!(Some(name.trim()).filter(|s| !s.is_empty())),
            );
        }
        if let Some(prompt) = &self.prompt {
            fields.insert("prompt".into(), json!(nonempty(prompt, "--prompt")?));
        }
        if self.no_max_runs || self.max_runs.is_some() {
            fields.insert("maxRuns".into(), json!(self.max_runs));
        }
        if self.no_expires_in {
            fields.insert("expiresAt".into(), Value::Null);
        } else if let Some(expires) = self.expires_in {
            duration(&expires)?;
            fields.insert("expiresIn".into(), json!(expires));
        }
        ensure!(
            !fields.is_empty() || !config.is_empty(),
            "Specify at least one field to update"
        );
        fields.insert("newAgentConfig".into(), Value::Object(config));
        fields.insert(
            "scheduleId".into(),
            json!(nonempty(&self.id, "Schedule id")?),
        );
        Ok(Value::Object(fields))
    }
}

async fn rpc(
    client: &mut Client,
    deadline: Instant,
    action: &str,
    mut request: Value,
    key: Option<&str>,
) -> Result<Value> {
    let request_id = key
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    ensure!(!request_id.trim().is_empty(), "--key cannot be empty");
    let request_type = format!("schedule/{action}");
    let response_type = format!("{request_type}/response");
    request["type"] = json!(request_type);
    request["requestId"] = json!(request_id);
    timeout_at(deadline, async {
        client.send_session(request).await?;
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            let payload = &message["payload"];
            if frame["type"] != "session" || payload["requestId"] != request_id {
                continue;
            }
            let kind = message["type"].as_str();
            if matches!(kind, Some("error" | "rpc_error")) {
                bail!(
                    "{}",
                    payload["error"]
                        .as_str()
                        .or(payload["message"].as_str())
                        .unwrap_or("host rejected schedule request")
                );
            }
            ensure!(
                kind == Some(response_type.as_str()),
                "unexpected response to {request_type}"
            );
            if let Some(error) = payload["error"].as_str() {
                bail!("{error}");
            }
            return Ok(payload.clone());
        }
    })
    .await
    .with_context(|| format!("{request_type} timed out; inspect the host before retrying"))?
}

async fn inspect(client: &mut Client, deadline: Instant, id: &str) -> Result<Value> {
    let result = rpc(client, deadline, "inspect", json!({"scheduleId":id}), None).await?;
    let schedule = &result["schedule"];
    ensure!(
        schedule["target"]["type"] == "new-agent",
        "Schedule not found: {id}"
    );
    Ok(schedule.clone())
}

pub(super) async fn execute(
    client: &mut Client,
    command: Schedule,
    remote: bool,
    key: Option<String>,
    json_output: bool,
) -> Result<()> {
    use Schedule::*;
    let deadline = Instant::now() + Duration::from_secs(90);
    let key = key.as_deref();
    let (action, request, output) = match command {
        Create(args) => ("create", args.into_wire(remote)?, Output::Row),
        Ls { all } => ("list", json!({}), Output::List { all }),
        Update(args) => ("update", args.into_wire(remote)?, Output::Record),
        Inspect { id } => {
            let result = inspect(client, deadline, nonempty(&id, "Schedule id")?).await?;
            return Output::Record.print(result, json_output);
        }
        Logs { id } => ("logs", id_arg(&id)?, Output::Logs),
        Pause { id } => ("pause", id_arg(&id)?, Output::Row),
        Resume { id } => ("resume", id_arg(&id)?, Output::Row),
        Delete { id } => ("delete", id_arg(&id)?, Output::Deleted),
        RunOnce { id } => ("run-once", id_arg(&id)?, Output::Row),
    };
    // Older hosts ignore unknown fields. Losing expiry would permit unbounded recurring work.
    ensure!(
        request.get("expiresIn").is_none()
            || client.info["features"]["pilsnerScheduleRelativeExpiry"] == true,
        "this host does not support --expires-in; upgrade the daemon before scheduling"
    );
    if matches!(action, "logs" | "pause" | "resume" | "run-once" | "update") {
        inspect(
            client,
            deadline,
            request["scheduleId"]
                .as_str()
                .context("missing schedule ID")?,
        )
        .await?;
    }
    let key = if matches!(action, "list" | "logs") {
        None
    } else {
        key
    };
    let reply = rpc(client, deadline, action, request, key).await?;
    let result = match output {
        Output::Row | Output::Record => reply.get("schedule").filter(|s| s.is_object()),
        Output::List { .. } => reply.get("schedules").filter(|s| s.is_array()),
        Output::Logs => reply.get("runs").filter(|s| s.is_array()),
        Output::Deleted => reply.get("scheduleId").filter(|s| s.is_string()),
    }
    .with_context(|| format!("missing data in schedule/{action} response"))?;
    output.print(result.clone(), json_output)
}

fn id_arg(id: &str) -> Result<Value> {
    Ok(json!({"scheduleId":nonempty(id, "Schedule id")?}))
}

#[derive(Clone, Copy)]
enum Output {
    Row,
    List { all: bool },
    Record,
    Logs,
    Deleted,
}

impl Output {
    fn print(self, value: Value, json_output: bool) -> Result<()> {
        let data = match self {
            Self::Record => value,
            Self::Row => schedule_row(&value),
            Self::List { all } => {
                let list = value.as_array().context("invalid schedule list")?;
                let visible: Vec<_> = list
                    .iter()
                    .filter(|s| all || s["target"]["type"] == "new-agent")
                    .map(schedule_row)
                    .collect();
                let hidden = list.len() - visible.len();
                if hidden > 0 && !json_output {
                    eprintln!(
                        "Schedules targeting existing agents: {hidden} hidden. Use --all to include them."
                    );
                }
                json!(visible)
            }
            Self::Logs => Value::Array(
                value
                    .as_array()
                    .context("invalid schedule logs")?
                    .iter()
                    .map(log_row)
                    .collect(),
            ),
            Self::Deleted => json!({"id":value,"status":"deleted"}),
        };
        if json_output {
            println!("{data}");
            return Ok(());
        }
        match self {
            Self::Record => print_record(&data),
            Self::Row | Self::List { .. } => table(
                &data,
                &[
                    ("ID", "id"),
                    ("NAME", "name"),
                    ("CADENCE", "cadence"),
                    ("TARGET", "target"),
                    ("STATUS", "status"),
                    ("NEXT RUN", "nextRunAt"),
                ],
            ),
            Self::Logs => table(
                &data,
                &[
                    ("RUN ID", "id"),
                    ("STATUS", "status"),
                    ("STARTED", "startedAt"),
                    ("AGENT", "agentId"),
                    ("OUTPUT", "output"),
                    ("ERROR", "error"),
                ],
            ),
            Self::Deleted => table(&data, &[("ID", "id"), ("STATUS", "status")]),
        }
        Ok(())
    }
}

fn schedule_row(schedule: &Value) -> Value {
    json!({
        "id":schedule["id"],"name":schedule["name"],"cadence":format_cadence(&schedule["cadence"], false),
        "target":format_target(&schedule["target"]),"status":schedule["status"],
        "nextRunAt":schedule["nextRunAt"],"lastRunAt":schedule["lastRunAt"]
    })
}

fn format_cadence(cadence: &Value, inspect: bool) -> String {
    if cadence["type"] == "cron" {
        let mut description = format!(
            "cron:{}",
            cadence["expression"].as_str().unwrap_or_default()
        );
        if let Some(timezone) = cadence["timezone"].as_str().filter(|s| !s.is_empty()) {
            description.push_str(&format!(" ({timezone})"));
        }
        return description;
    }
    let ms = cadence["everyMs"].as_u64().unwrap_or(0);
    if inspect {
        return format!("every:{ms}ms");
    }
    let seconds = ms / 1000;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let mut description = String::from("every:");
    if h > 0 {
        description.push_str(&format!("{h}h"));
    }
    if m > 0 {
        description.push_str(&format!("{m}m"));
    }
    if s > 0 || seconds == 0 {
        description.push_str(&format!("{s}s"));
    }
    description
}

fn short_id(id: &str) -> String {
    id.chars().take(7).collect()
}

fn format_target(target: &Value) -> String {
    let kind = target["type"].as_str().unwrap_or_default();
    if kind != "new-agent" {
        return format!(
            "{kind}:{}",
            short_id(target["agentId"].as_str().unwrap_or_default())
        );
    }
    let mut label = format!(
        "{kind}:{}",
        target["config"]["provider"].as_str().unwrap_or_default()
    );
    if let Some(model) = target["config"]["model"].as_str().filter(|s| !s.is_empty()) {
        label.push('/');
        label.push_str(model);
    }
    label
}

fn log_row(run: &Value) -> Value {
    json!({
        "id":run["id"],"status":run["status"],"startedAt":run["startedAt"],
        "agentId":run["agentId"].as_str().map(short_id),"output":run["output"],"error":run["error"]
    })
}

fn display(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn table(data: &Value, columns: &[(&str, &str)]) {
    println!(
        "{}",
        columns
            .iter()
            .map(|(header, _)| *header)
            .collect::<Vec<_>>()
            .join("\t")
    );
    let print_row = |row: &Value| {
        println!(
            "{}",
            columns
                .iter()
                .map(|(_, key)| {
                    if row[*key].is_null() {
                        "-".to_owned()
                    } else {
                        display(&row[*key])
                    }
                })
                .collect::<Vec<_>>()
                .join("\t")
        );
    };
    if let Some(rows) = data.as_array() {
        for row in rows {
            print_row(row);
        }
    } else {
        print_row(data);
    }
}

fn print_record(schedule: &Value) {
    for (label, field) in [("Id", "id"), ("Name", "name"), ("Prompt", "prompt")] {
        println!("{label}: {}", display(&schedule[field]));
    }
    println!("Cadence: {}", format_cadence(&schedule["cadence"], true));
    println!("Target: {}", format_target(&schedule["target"]));
    if schedule["target"]["type"] == "new-agent" {
        let config = &schedule["target"]["config"];
        println!(
            "ArchiveOnFinish: {}",
            config["archiveOnFinish"].as_bool().unwrap_or(true)
        );
    }
    for (label, field) in [
        ("Status", "status"),
        ("CreatedAt", "createdAt"),
        ("UpdatedAt", "updatedAt"),
        ("NextRunAt", "nextRunAt"),
        ("LastRunAt", "lastRunAt"),
        ("PausedAt", "pausedAt"),
        ("ExpiresAt", "expiresAt"),
        ("MaxRuns", "maxRuns"),
    ] {
        println!("{label}: {}", display(&schedule[field]));
    }
    println!(
        "RunCount: {}",
        schedule["runs"].as_array().map_or(0, Vec::len)
    );
}
