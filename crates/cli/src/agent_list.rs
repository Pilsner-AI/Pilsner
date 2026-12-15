//! Read bounded pages of the agent directory, without fetching agent histories.
use crate::{
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use pilsner_client::Client;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, IsTerminal, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

#[derive(Args)]
pub(super) struct List {
    /// Include archived and background agents.
    #[arg(short, long)]
    all: bool,
    /// List across directories.
    #[arg(short, long, conflicts_with = "cwd")]
    global: bool,
    /// Include background agents and agents in background workspaces.
    #[arg(long)]
    background: bool,
    /// Limit the list to this directory and its descendants.
    #[arg(long, value_name = "PATH")]
    cwd: Option<PathBuf>,
    /// Match an exact label. Repeat to require multiple labels.
    #[arg(long, value_name = "KEY=VALUE")]
    label: Vec<String>,
    /// Match the thinking option ID.
    #[arg(long, value_name = "ID")]
    thinking: Option<String>,
    /// Omit table headers.
    #[arg(long)]
    no_headers: bool,
    /// Disable colored status in tables.
    #[arg(long)]
    no_color: bool,
    /// Use the legacy raw archived-only list.
    #[arg(long, conflicts_with_all = ["all", "global", "background", "cwd", "label", "thinking", "no_headers", "no_color", "quiet", "output_format"])]
    pub(super) archived: bool,
}

struct Filters {
    scope: Scope,
    cwd: Option<PathBuf>,
    labels: BTreeMap<String, String>,
    thinking: Option<String>,
}

fn error(output: Output, code: &str, message: String) -> anyhow::Error {
    if matches!(output, Output::Table) {
        anyhow::anyhow!("{message}")
    } else {
        RenderedError(structured(
            output,
            &json!({"error":{"code":code,"message":message}}),
        ))
        .into()
    }
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    options: List,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let mut labels = BTreeMap::new();
    for label in &options.label {
        let (key, value) = label
            .split_once('=')
            .filter(|(key, _)| !key.trim().is_empty())
            .ok_or_else(|| {
                error(
                    output,
                    "INVALID_LABEL",
                    format!("Invalid label format: {label}"),
                )
            })?;
        labels.insert(key.to_owned(), value.to_owned());
    }
    let thinking = options.thinking.as_deref().map(str::trim);
    if thinking.is_some_and(|id| !valid_id(id, 512)) {
        return Err(error(
            output,
            "INVALID_THINKING_OPTION",
            "Invalid --thinking option ID".into(),
        ));
    }
    let failure = |e: anyhow::Error| {
        error(
            output,
            "LIST_AGENTS_FAILED",
            format!("Failed to list agents: {e:#}"),
        )
    };
    let scope = Scope::from_env().map_err(failure)?;
    if options.global && (scope.workspace.is_some() || scope.agent.is_some()) {
        return Err(error(
            output,
            "INVALID_OPTIONS",
            "--global cannot be used from a launch workspace".into(),
        ));
    }
    let remote = host.is_some();
    let filters = Filters {
        scope,
        cwd: options
            .cwd
            .as_deref()
            .map(|path| directory(path, remote))
            .transpose()
            .map_err(failure)?,
        labels,
        thinking: thinking.map(str::to_owned),
    };
    let mut client = crate::connect(home, host).await.map_err(failure)?;
    let rows = list(&mut client, &options, filters, remote).await;
    let _ = client.close().await;
    print(&rows.map_err(failure)?, &options, output, quiet)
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
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            part => normalized.push(part),
        }
    }
    Ok(normalized)
}

async fn workspace(
    client: &mut Client,
    scope: Scope,
    remote: bool,
    deadline: Instant,
) -> Result<Option<String>> {
    if scope.workspace.is_none() && scope.agent.is_none() {
        return Ok(None);
    }
    match std::env::var("PILSNER_AGENT_SERVER_ID") {
        Ok(server) => ensure!(
            client.info["serverId"] == server,
            "launch workspace belongs to a different host"
        ),
        Err(std::env::VarError::NotPresent) => ensure!(
            !remote,
            "cannot verify the launch workspace on a remote host"
        ),
        Err(_) => bail!("invalid PILSNER_AGENT_SERVER_ID launch scope"),
    }
    let Some(agent) = scope.agent else {
        return Ok(scope.workspace);
    };
    let payload = request(
        client,
        deadline,
        json!({"type":"fetch_agent_request","agentId":agent}),
        "fetch_agent_response",
    )
    .await?;
    let entry = &payload["agent"];
    ensure!(
        entry["id"] == agent,
        "host did not return the exact launch agent"
    );
    let resolved = entry["workspaceId"]
        .as_str()
        .filter(|w| valid_id(w, 256))
        .context("launch agent has no workspace")?;
    ensure!(
        scope.workspace.as_deref().is_none_or(|w| w == resolved),
        "launch agent is outside the inherited workspace"
    );
    Ok(Some(resolved.to_owned()))
}

async fn request(
    client: &mut Client,
    deadline: Instant,
    mut query: Value,
    response: &str,
) -> Result<Value> {
    let id = Uuid::new_v4().to_string();
    query["requestId"] = json!(id);
    timeout_at(deadline, async {
        client.send_session(query).await?;
        loop {
            let mut frame = client.recv().await?;
            if frame["type"] != "session" {
                continue;
            }
            let message = &mut frame["message"];
            let payload = &message["payload"];
            if payload["requestId"] != id {
                continue;
            }
            match message["type"].as_str() {
                Some("error" | "rpc_error") => bail!(
                    "{}",
                    payload["error"]
                        .as_str()
                        .or(payload["message"].as_str())
                        .unwrap_or("Host rejected the agent directory request")
                ),
                Some(kind) if kind == response => {
                    if let Some(error) = payload["error"].as_str() {
                        bail!("{error}");
                    }
                    return Ok(message["payload"].take());
                }
                _ => {}
            }
        }
    })
    .await
    .context("agent directory request timed out")?
}

async fn list(
    client: &mut Client,
    options: &List,
    filters: Filters,
    remote: bool,
) -> Result<Vec<Value>> {
    let Filters {
        scope,
        cwd,
        labels,
        thinking,
    } = filters;
    let deadline = Instant::now() + Duration::from_secs(60);
    let workspace = workspace(client, scope, remote, deadline).await?;
    let mut query = json!({"type":"fetch_agents_request", "sort":[{"key":"created_at","direction":"desc"}], "page":{"limit":200}});
    let mut filter = json!({});
    if !options.global && !options.all {
        query["scope"] = json!("active");
    }
    let include_background = options.background || options.all;
    if include_background {
        // Older Pilsner releases support this filter without the corresponding Paseo flag.
        ensure!(
            client.info["features"]["backgroundWorkspaces"] == true
                || client.info["features"]["pilsnerProjection"] == true,
            "Update the host to list background agents"
        );
        filter["includeBackground"] = json!(true);
    }
    if options.all {
        filter["includeArchived"] = json!(true);
    }
    if let Some(workspace) = &workspace {
        filter["workspaceId"] = json!(workspace);
    }
    if let Some(cwd) = &cwd {
        filter["cwd"] = json!(cwd);
    }
    if !labels.is_empty() {
        filter["labels"] = json!(labels);
    }
    if let Some(thinking) = &thinking {
        filter["thinkingOptionId"] = json!(thinking);
    }
    if filter != json!({}) {
        query["filter"] = filter;
    }

    let mut agents = Vec::new();
    let mut ids = HashSet::new();
    let mut cursors = HashSet::new();
    loop {
        let page = request(client, deadline, query.clone(), "fetch_agents_response").await?;
        for entry in page["entries"]
            .as_array()
            .context("host returned an invalid agent page")?
        {
            let agent = &entry["agent"];
            let id = agent["id"]
                .as_str()
                .filter(|id| valid_id(id, 256))
                .context("host returned an invalid agent ID")?;
            if let Some(workspace) = &workspace {
                ensure!(
                    agent["workspaceId"] == *workspace,
                    "host returned an agent outside the launch workspace"
                );
            }
            if !options.all && !agent["archivedAt"].is_null()
                || !include_background && agent["background"] == true
                || cwd.as_ref().is_some_and(|cwd| {
                    !agent["cwd"]
                        .as_str()
                        .is_some_and(|path| Path::new(path).starts_with(cwd))
                })
                || labels
                    .iter()
                    .any(|(key, value)| agent["labels"][key] != *value)
                || thinking
                    .as_deref()
                    .is_some_and(|id| thinking_id(agent) != Some(id))
            {
                continue;
            }
            if ids.insert(id.to_owned()) {
                agents.push(agent.clone());
            }
        }
        let info = page["pageInfo"]
            .as_object()
            .context("host returned no agent page information")?;
        match info.get("nextCursor") {
            None | Some(Value::Null) => {
                ensure!(
                    info.get("hasMore") != Some(&Value::Bool(true)),
                    "host omitted the next agent cursor"
                );
                break;
            }
            Some(cursor) => {
                let cursor = cursor
                    .as_str()
                    .filter(|c| !c.is_empty())
                    .context("host returned an invalid agent cursor")?;
                ensure!(
                    cursors.insert(cursor.to_owned()),
                    "host repeated an agent cursor"
                );
                query["page"]["cursor"] = json!(cursor);
            }
        }
    }
    // Pages are already in immutable creation-time order; the stable sort groups by status.
    agents.sort_by_key(|agent| match agent["status"].as_str() {
        Some("running") => 0,
        Some("idle") => 1,
        _ => 2,
    });
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let home = std::env::home_dir();
    Ok(agents
        .iter()
        .map(|agent| list_item(agent, home.as_deref(), now))
        .collect())
}

fn nonempty(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn thinking_id(agent: &Value) -> Option<&str> {
    if let Some(effective) = agent.get("effectiveThinkingOptionId") {
        nonempty(effective)
    } else {
        nonempty(
            agent["runtimeInfo"]
                .get("thinkingOptionId")
                .unwrap_or(&agent["thinkingOptionId"]),
        )
    }
}

fn list_item(agent: &Value, home: Option<&Path>, now: i64) -> Value {
    let id = agent["id"].as_str().unwrap_or_default();
    let provider = agent["provider"].as_str().unwrap_or("-");
    let model = nonempty(&agent["runtimeInfo"]["model"]).or_else(|| {
        nonempty(&agent["model"]).filter(|model| !model.eq_ignore_ascii_case("default"))
    });
    let cwd = agent["cwd"].as_str().unwrap_or("-");
    let shortened = home
        .and_then(|home| Path::new(cwd).strip_prefix(home).ok())
        .map(|path| {
            if path.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", path.display())
            }
        });
    let labels = agent["labels"].as_object().cloned().unwrap_or_default();
    let mut row = json!({
        "id":id, "shortId":id.chars().take(7).collect::<String>(), "name":agent["title"].as_str().unwrap_or("-"),
        "provider":model.map_or_else(|| provider.to_owned(), |model| format!("{provider}/{model}")),
        "thinking":thinking_id(agent).unwrap_or("auto"), "status":agent["status"], "cwd":shortened.as_deref().unwrap_or(cwd),
        "created":relative(agent["createdAt"].as_str().unwrap_or(""), now), "background":agent["background"] == true, "labels":labels,
        "workspaceId":agent["workspaceId"], "createdAt":agent["createdAt"], "updatedAt":agent["updatedAt"],
        "lastUserMessageAt":agent["lastUserMessageAt"], "archivedAt":agent["archivedAt"],
    });
    for field in ["backgroundWork", "waitingOn"] {
        if let Some(value) = agent.get(field) {
            row[field] = value.clone();
        }
    }
    row
}

// The host sends UTC timestamps. Fall back to the literal date when it is unfamiliar.
fn utc_seconds(input: &str) -> Option<i64> {
    let (date, time) = input.strip_suffix('Z')?.split_once('T')?;
    let parse = |part: &str| part.parse::<i64>().ok();
    let mut date = date.split('-');
    let mut year = parse(date.next()?)?;
    let month = parse(date.next()?)?;
    let day = parse(date.next()?)?;
    let mut time = time.split(':');
    let hour = parse(time.next()?)?;
    let minute = parse(time.next()?)?;
    let second = parse(time.next()?.split('.').next()?)?;
    if !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
        || date.next().is_some()
        || time.next().is_some()
    {
        return None;
    }
    // Count Gregorian days with March as the first month.
    year -= i64::from(month <= 2);
    let month = if month > 2 { month - 3 } else { month + 9 };
    let days =
        year * 365 + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 719_469;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

fn relative(created: &str, now: i64) -> String {
    let Some(at) = utc_seconds(created) else {
        return created.to_owned();
    };
    match now - at {
        n if n < 60 => "just now".into(),
        n if n < 3600 => format!("{} minutes ago", n / 60),
        n if n < 86_400 => format!("{} hours ago", n / 3600),
        n => format!("{} days ago", n / 86_400),
    }
}

fn print(rows: &[Value], options: &List, output: Output, quiet: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if quiet {
        for row in rows {
            writeln!(out, "{}", row["shortId"].as_str().unwrap_or("-"))?;
        }
        return Ok(());
    }
    if !matches!(output, Output::Table) {
        writeln!(out, "{}", structured(output, &json!(rows)))?;
        return Ok(());
    }
    if rows.is_empty() {
        writeln!(out, "No results")?;
        return Ok(());
    }
    let color = !options.no_color && out.is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let columns = [
        ("AGENT ID", "shortId", 12),
        ("NAME", "name", 20),
        ("PROVIDER", "provider", 15),
        ("THINKING", "thinking", 12),
        ("STATUS", "status", 10),
        ("CWD", "cwd", 30),
        ("CREATED", "created", 15),
        ("BACKGROUND", "background", 10),
    ];
    let columns = if options.all || options.background {
        &columns[..]
    } else {
        &columns[..7]
    };
    if !options.no_headers {
        let headings: Vec<_> = columns
            .iter()
            .map(|(heading, _, width)| format!("{heading:<width$}"))
            .collect();
        writeln!(out, "{}", headings.join("  ").trim_end())?;
    }
    for row in rows {
        let cells: Vec<_> = columns
            .iter()
            .map(|(_, key, width)| {
                let text = if *key == "background" {
                    if row[*key] == true { "yes" } else { "-" }
                } else {
                    row[*key].as_str().unwrap_or("-")
                };
                let mut text: String = text
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                if text.chars().count() > *width {
                    text = text.chars().take(*width - 3).chain("...".chars()).collect();
                }
                let pad = format!("{text:<width$}");
                if *key == "status" && color {
                    let code = match text.as_str() {
                        "running" => 32,
                        "idle" => 33,
                        "error" => 31,
                        _ => return pad,
                    };
                    return format!("\x1b[{code}m{pad}\x1b[0m");
                }
                pad
            })
            .collect();
        writeln!(out, "{}", cells.join("  ").trim_end())?;
    }
    Ok(())
}
