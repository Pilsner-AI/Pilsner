//! Import an existing native session through the local owner connection.
use crate::{
    Cli, connect,
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
    path_arg,
};
use anyhow::{Result, ensure};
use clap::Args;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub(super) struct Sessions {
    /// Provider whose native history to search. Portable transcript imports use `agent import`.
    #[arg(long, default_value = "codex", value_parser = ["codex", "opencode"])]
    provider: String,
    /// Search eligible registered checkouts instead of the current directory.
    #[arg(long, conflicts_with_all = ["cwd", "workspace_id"])]
    all: bool,
    /// Registered checkout to search. Defaults to the current directory.
    #[arg(long)]
    cwd: Option<PathBuf>,
    /// Disambiguate multiple workspaces in the same checkout.
    #[arg(long)]
    workspace_id: Option<String>,
    /// Match text in the saved title or thread ID.
    #[arg(long)]
    query: Option<String>,
    /// Earliest activity timestamp, in RFC 3339 format.
    #[arg(long)]
    since: Option<chrono::DateTime<chrono::FixedOffset>>,
    /// Maximum number of results from the recent window.
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(1..=200))]
    limit: u16,
}

#[derive(Args)]
pub(super) struct Options {
    /// Provider session or thread ID.
    #[arg(value_name = "SESSION")]
    session: String,
    /// Provider that owns the session.
    #[arg(long, value_parser = ["codex", "opencode", "t3code", "claude", "pi", "omp", "acp", "copilot", "muse"])]
    provider: String,
    /// Portable transcript file or harness export directory. Required for T3 Code and other file-backed imports.
    #[arg(long, requires = "provider")]
    source: Option<PathBuf>,
    /// Directory for the imported agent. Defaults to the current directory.
    #[arg(long)]
    cwd: Option<PathBuf>,
    /// Disambiguate multiple workspaces in the same checkout.
    #[arg(long)]
    workspace_id: Option<String>,
    /// Create a new workspace at this registered project root.
    #[arg(long, conflicts_with = "workspace_id")]
    new_workspace: bool,
    /// Add a label in KEY=VALUE form. Repeat for multiple labels.
    #[arg(long = "label", value_name = "KEY=VALUE")]
    labels: Vec<String>,
}

#[derive(Args)]
pub(super) struct TopLevel {
    /// Provider session ID, or "paseo" for a snapshot import.
    #[arg(value_name = "SESSION-OR-PASEO")]
    target: String,
    /// Provider that owns the session (required for a provider session).
    #[arg(long, value_parser = ["codex", "opencode", "t3code", "claude", "pi", "omp", "acp", "copilot", "muse"], conflicts_with_all = ["dry_run", "report", "configuration", "rollback"])]
    provider: Option<String>,
    /// Directory for the imported agent. Defaults to the current directory.
    #[arg(long, requires = "provider")]
    cwd: Option<PathBuf>,
    /// Disambiguate multiple workspaces in the same checkout.
    #[arg(long, requires = "provider")]
    workspace_id: Option<String>,
    /// Create a new workspace at this registered project root.
    #[arg(long, requires = "provider", conflicts_with = "workspace_id")]
    new_workspace: bool,
    /// Add a label in KEY=VALUE form. Repeat for multiple labels.
    #[arg(long = "label", value_name = "KEY=VALUE", requires = "provider")]
    labels: Vec<String>,
    #[command(flatten)]
    snapshot: Snapshot,
}

#[derive(Args)]
pub(super) struct Snapshot {
    #[arg(long)]
    pub(super) source: Option<PathBuf>,
    #[arg(long, conflicts_with = "rollback")]
    pub(super) dry_run: bool,
    #[arg(long, conflicts_with_all = ["rollback", "dry_run"])]
    pub(super) report: bool,
    /// Show safe imported configuration for review without applying it.
    #[arg(long, conflicts_with_all = ["report", "rollback", "dry_run"])]
    pub(super) configuration: bool,
    #[arg(long)]
    pub(super) rollback: bool,
}

pub(super) enum Mode {
    Session(Options),
    Snapshot(Snapshot),
}

impl TopLevel {
    pub(super) fn is_session(&self) -> bool {
        self.target != "paseo"
    }

    pub(super) fn resolve(self, output: Output) -> Result<Mode> {
        match (self.target.as_str(), self.provider) {
            ("paseo", None) => Ok(Mode::Snapshot(self.snapshot)),
            ("paseo", Some(_)) => Err(failure(
                output,
                "INVALID_IMPORT_OPTIONS",
                "Snapshot import uses 'pilsner import paseo'; use 'pilsner agent import' for a provider session.",
            )),
            (_, Some(provider)) => Ok(Mode::Session(Options {
                session: self.target,
                provider,
                cwd: self.cwd,
                workspace_id: self.workspace_id,
                new_workspace: self.new_workspace,
                labels: self.labels,
                source: self.snapshot.source,
            })),
            (_, None) => Err(failure(
                output,
                "MISSING_PROVIDER",
                "Specify a supported provider (codex, opencode, t3code, claude, pi, omp, acp, copilot or muse), or use 'pilsner import paseo'.",
            )),
        }
    }
}

pub(super) fn require_owner(cli: &Cli) -> Result<()> {
    ensure!(
        cli.host.is_none()
            && !Scope::from_env()?.is_bound()
            && std::env::var_os("PILSNER_AGENT_SERVER_ID").is_none(),
        "Native session commands require a direct local owner; remove --host and run outside an agent launch context."
    );
    Ok(())
}

fn failure(output: Output, code: &str, message: &str) -> anyhow::Error {
    let rendered = match output {
        Output::Table => format!("Error: {message}"),
        _ => structured(output, &json!({"error":{"code":code,"message":message}})),
    };
    RenderedError(rendered).into()
}

pub(super) async fn execute(home: &Path, options: Options, cli: &Cli) -> Result<()> {
    let output = cli.output();
    require_owner(cli).map_err(|_| failure(output, "AGENT_IMPORT_LOCAL_OWNER_REQUIRED",
        "Agent import requires a direct local owner; run outside an agent launch context without --host."))?;
    let session = options.session.trim();
    if options.new_workspace && options.provider != "codex" {
        return Err(failure(
            output,
            "INVALID_WORKSPACE",
            "Only Codex native imports can create a workspace; register the checkout and import other harnesses into an existing workspace.",
        ));
    }
    let portable = matches!(
        options.provider.as_str(),
        "t3code" | "claude" | "pi" | "omp" | "acp" | "copilot" | "muse"
    );
    if portable && options.source.is_none() {
        return Err(failure(
            output,
            "IMPORT_SOURCE_REQUIRED",
            "This harness requires --source pointing to a read-only transcript export or harness home.",
        ));
    }
    if !portable && options.source.is_some() {
        return Err(failure(
            output,
            "INVALID_IMPORT_SOURCE",
            "--source is only supported for portable transcript imports; Codex and OpenCode use their native history APIs.",
        ));
    }
    if session == "-" || !valid_id(session, 256) || options.session.chars().any(char::is_control) {
        return Err(failure(
            output,
            "INVALID_SESSION_ID",
            "Supply a non-empty provider session ID of at most 256 bytes.",
        ));
    }
    if options.cwd.as_ref().is_some_and(|cwd| {
        cwd.as_os_str().is_empty() || cwd.to_str().is_some_and(|path| path.trim().is_empty())
    }) {
        return Err(failure(
            output,
            "INVALID_CWD",
            "--cwd must be a non-empty working directory path.",
        ));
    }
    let cwd = path_arg(options.cwd, false).map_err(|_| {
        failure(
            output,
            "INVALID_CWD",
            "Could not resolve the import working directory.",
        )
    })?;
    let mut labels = BTreeMap::new();
    for label in &options.labels {
        let invalid = || {
            failure(
                output,
                "INVALID_LABEL",
                "Use --label KEY=VALUE with a non-empty, unreserved key.",
            )
        };
        let (key, value) = label.split_once('=').ok_or_else(invalid)?;
        let key = key.trim();
        if !valid_id(key, 256)
            || key.to_ascii_lowercase().starts_with("paseo.")
            || value.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        labels.insert(key, value);
    }
    if serde_json::to_vec(&labels)?.len() > 64 * 1024 {
        return Err(failure(output, "INVALID_LABEL", "Labels exceed 64 KiB."));
    }

    let mut client = connect(home, None).await.map_err(|_| {
        failure(
            output,
            "DAEMON_NOT_RUNNING",
            "Could not connect to the local Pilsner daemon.",
        )
    })?;
    let key = cli
        .key
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let mut args =
        json!({"provider": options.provider, "sessionId": session, "cwd": cwd, "labels": labels});
    if let Some(id) = options.workspace_id {
        args["workspaceId"] = json!(id);
    }
    if options.new_workspace {
        args["newWorkspace"] = json!(true);
    }
    if let Some(source) = options.source {
        let source = path_arg(Some(source), false).map_err(|_| {
            failure(
                output,
                "INVALID_IMPORT_SOURCE",
                "Could not resolve the transcript source path.",
            )
        })?;
        args["sourcePath"] = json!(source);
    }
    let result = client.request_keyed("agent.import", args, &key).await
        .map_err(|_| failure(output, "AGENT_IMPORT_FAILED",
            "The host did not confirm the import. Check the provider session and directory, and inspect the host before retrying."))?;
    let id = result["id"].as_str().filter(|id| valid_id(id, 256));
    let status = result["status"]
        .as_str()
        .filter(|status| valid_id(status, 128));
    let (Some(id), Some(status), Some(title)) = (id, status, result["title"].as_str()) else {
        return Err(failure(
            output,
            "AGENT_IMPORT_INVALID_RECEIPT",
            "The host returned an invalid import receipt.",
        ));
    };
    if result["provider"] != options.provider || result["sessionId"] != session {
        return Err(failure(
            output,
            "AGENT_IMPORT_INVALID_RECEIPT",
            "The host returned a different provider session.",
        ));
    }
    let status = if status == "running" {
        "running"
    } else {
        "created"
    };
    if cli.quiet {
        println!("{id}");
    } else if matches!(output, Output::Table) {
        println!("AGENT ID  STATUS  PROVIDER  CWD  TITLE");
        println!(
            "{}  {status}  {}  {}  {}",
            cell(id),
            options.provider,
            cell(&cwd),
            cell(title)
        );
    } else {
        let receipt: Value = json!({"agentId":id,"status":status,"provider":options.provider,"cwd":cwd,"title":title});
        println!("{}", structured(output, &receipt));
    }
    Ok(())
}

fn cell(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub(super) async fn list(home: &Path, options: Sessions, cli: &Cli) -> Result<()> {
    let output = cli.output();
    require_owner(cli).map_err(|_| {
        failure(
            output,
            "SESSION_LIST_LOCAL_OWNER_REQUIRED",
            "Run agent sessions directly as the local owner without --host.",
        )
    })?;
    if options.all && options.provider == "opencode" {
        return Err(failure(
            output,
            "INVALID_CWD",
            "Select one registered OpenCode checkout with --cwd instead of --all.",
        ));
    }
    let cwd = (!options.all)
        .then(|| path_arg(options.cwd, false))
        .transpose()
        .map_err(|_| {
            failure(
                output,
                "INVALID_CWD",
                "Could not resolve the working directory.",
            )
        })?;
    let args = json!({
        "cwd":cwd, "providers":[options.provider], "limit":options.limit, "query":options.query,
        "workspaceId":options.workspace_id,"since":options.since.map(|date| date.to_rfc3339()),
    });
    let mut client = connect(home, None).await.map_err(|_| {
        failure(
            output,
            "DAEMON_NOT_RUNNING",
            "Could not connect to the local Pilsner daemon.",
        )
    })?;
    let result = client.request("agent.sessions", args).await.map_err(|_| {
        failure(
            output,
            "SESSION_LIST_FAILED",
            "Could not list sessions. Check the registered workspace and provider configuration.",
        )
    })?;
    if result["providerErrors"]
        .as_array()
        .is_some_and(|errors| !errors.is_empty())
    {
        return Err(failure(
            output,
            "PROVIDER_UNAVAILABLE",
            "The provider could not list saved sessions.",
        ));
    }
    let invalid = || {
        failure(
            output,
            "INVALID_SESSION_LIST",
            "The host returned an invalid session list.",
        )
    };
    let rows = result["entries"]
        .as_array()
        .filter(|rows| rows.len() <= options.limit as usize)
        .ok_or_else(invalid)?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row["providerHandleId"]
            .as_str()
            .filter(|id| valid_id(id, 256))
            .ok_or_else(invalid)?;
        let at = row["lastActivityAt"]
            .as_str()
            .filter(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok())
            .ok_or_else(invalid)?;
        if row["providerId"] != options.provider
            || !(row["title"].is_null() || row["title"].is_string())
        {
            return Err(invalid());
        }
        let path = row["cwd"]
            .as_str()
            .filter(|p| Path::new(p).is_absolute())
            .ok_or_else(invalid)?;
        items.push((id, at, path, row["title"].as_str().unwrap_or("")));
    }
    if cli.quiet {
        for (id, ..) in items {
            println!("{id}");
        }
    } else if matches!(output, Output::Table) {
        if items.is_empty() {
            println!("No matching saved sessions.");
        } else {
            let directory = if options.all { "CWD  " } else { "" };
            println!("SESSION ID  LAST ACTIVITY  {directory}TITLE");
            for (id, at, path, title) in items {
                if options.all {
                    println!("{id}  {at}  {}  {}", cell(path), cell(title));
                } else {
                    println!("{id}  {at}  {}", cell(title));
                }
            }
        }
    } else {
        println!("{}", structured(output, &result));
    }
    Ok(())
}
