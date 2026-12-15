//! Account quota views for the v0.21.3 usage report stream.
use crate::output::{Output as Format, RenderedError, structured};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use pilsner_client::Client;
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    io::{self, IsTerminal as _, Write as _},
    path::Path,
    time::Duration,
};
use tokio::time::timeout;
use uuid::Uuid;

#[derive(Args)]
pub(crate) struct Usage {
    /// Show account quota associated with this exact agent ID.
    #[arg(long, global = true, value_name = "ID")]
    agent: Option<String>,
    /// Refresh usage instead of using the host cache.
    #[arg(long, global = true)]
    refresh: bool,
    /// Omit table headers.
    #[arg(long, global = true)]
    no_headers: bool,
    /// Disable colored output.
    #[arg(long, global = true)]
    no_color: bool,
    #[command(subcommand)]
    command: Option<Selection>,
}

#[derive(Subcommand)]
enum Selection {
    /// List account quotas and balances.
    Ls,
    /// Show a complete account usage report.
    Inspect {
        /// Exact opaque report ID.
        #[arg(value_name = "REPORT-ID")]
        id: String,
    },
}

enum Output {
    List(Vec<Value>),
    Inspect(Value),
}

struct Failure {
    code: &'static str,
    message: String,
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self {
            code: "UNKNOWN_ERROR",
            message: format!("{error:#}"),
        }
    }
}

pub(crate) async fn execute(
    home: &Path,
    host: Option<&str>,
    selection: Usage,
    format: Format,
    quiet: bool,
) -> Result<()> {
    let result = if matches!(selection.command, Some(Selection::Inspect { .. }))
        && selection.agent.is_some()
    {
        Err(Failure {
            code: "INVALID_OPTIONS",
            message: "--agent cannot be combined with usage inspect. Use usage ls --agent <id> for agent account usage, or usage inspect <report-id> for an exact report.".into(),
        })
    } else {
        match super::connect(home, host).await {
            Ok(mut client) => {
                let result = run(&mut client, &selection).await;
                let _ = client.close().await;
                result
            }
            Err(error) => Err(error.into()),
        }
    };
    match result {
        Ok(output) => print(output, &selection, format, quiet),
        Err(error) => {
            let message = if !matches!(format, Format::Table) {
                structured(
                    format,
                    &json!({"error":{"code":error.code,"message":error.message}}),
                )
            } else if !selection.no_color && io::stderr().is_terminal() {
                format!("\x1b[31mError: \x1b[0m{}", error.message)
            } else {
                format!("Error: {}", error.message)
            };
            Err(RenderedError(message).into())
        }
    }
}

async fn run(client: &mut Client, options: &Usage) -> Result<Output, Failure> {
    if client.info["features"]["usageSources"] != true {
        return Err(Failure {
            code: "UNSUPPORTED_HOST",
            message: "Update the host to use usage reports.".into(),
        });
    }
    let Some(Selection::Inspect { id }) = &options.command else {
        let mut query = json!({});
        if let Some(agent) = &options.agent {
            query["agentId"] = json!(agent);
        }
        if options.refresh {
            query["forceRefresh"] = json!(true);
        }
        return Ok(Output::List(reports(client, query).await?));
    };

    // Host discovery may need to run before an opaque ID can be resolved.
    let mut found = find(reports(client, json!({})).await?, id);
    if found.is_none() || options.refresh {
        let mut query = json!({"reportIds":[id]});
        if options.refresh {
            query["forceRefresh"] = json!(true);
        }
        found = find(reports(client, query).await?, id);
    }
    found.map(Output::Inspect).ok_or_else(|| Failure {
        code: "REPORT_NOT_FOUND",
        message: format!("Unknown usage report: {id}"),
    })
}

fn find(entries: Vec<Value>, id: &str) -> Option<Value> {
    entries.into_iter().find(|entry| entry["id"] == id)
}

async fn reports(client: &mut Client, mut query: Value) -> Result<Vec<Value>> {
    let id = Uuid::new_v4().to_string();
    query["type"] = json!("usage.list_reports.request");
    query["requestId"] = json!(id);
    timeout(Duration::from_secs(60), async {
        client.send_session(query).await?;
        let mut entries = Vec::new();
        let mut bytes = 0usize;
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
                Some("usage.list_reports.update") => {
                    let entry = message["payload"]["report"].take();
                    ensure!(
                        entry["id"].is_string() && entry["report"]["status"].is_string(),
                        "invalid usage report from the host"
                    );
                    bytes += serde_json::to_vec(&entry)?.len();
                    ensure!(
                        entries.len() < 128 && bytes <= 8 * 1024 * 1024,
                        "usage report limit exceeded"
                    );
                    entries.push(entry);
                }
                Some("usage.list_reports.response") => {
                    if let Some(error) = payload["error"].as_str() {
                        bail!("{error}");
                    }
                    return Ok(entries);
                }
                Some("rpc_error" | "error") => {
                    bail!(
                        "{}",
                        payload["error"]
                            .as_str()
                            .or(payload["message"].as_str())
                            .unwrap_or("Host rejected the usage request.")
                    );
                }
                _ => {}
            }
        }
    })
    .await
    .context("usage report request timed out")?
}

fn print(output: Output, options: &Usage, format: Format, quiet: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if quiet {
        match output {
            Output::List(entries) => {
                for entry in entries {
                    writeln!(out, "{}", value(&entry["id"]))?;
                }
            }
            Output::Inspect(entry) => writeln!(out, "{}", value(&entry["id"]))?,
        }
    } else if !matches!(format, Format::Table) {
        if matches!(format, Format::Yaml) {
            writeln!(out, "---")?;
        }
        match output {
            Output::List(entries) => serde_json::to_writer(&mut out, &entries)?,
            Output::Inspect(entry) => serde_json::to_writer(&mut out, &entry)?,
        }
        writeln!(out)?;
    } else {
        match output {
            Output::List(entries) => writeln!(out, "{}", table(&entries, options.no_headers))?,
            Output::Inspect(entry) => writeln!(out, "{}", inspect(&entry))?,
        }
    }
    Ok(())
}

fn value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(n) if n.is_f64() => n.as_f64().map_or_else(|| "-".into(), |n| n.to_string()),
        Value::Number(n) => n.to_string(),
        _ => "-".into(),
    }
}

fn percent(input: &Value) -> String {
    if input.is_number() {
        format!("{}%", value(input))
    } else {
        "-".into()
    }
}

fn items(input: &Value) -> impl Iterator<Item = &Value> {
    input.as_array().into_iter().flatten()
}

fn reason(report: &Value) -> String {
    match report["status"].as_str() {
        Some("not_fetched") => "Not fetched yet. Run with --refresh to fetch it.".into(),
        Some("error") => {
            let error = value(&report["error"]);
            if let Some(retry) = report["retryAt"].as_str() {
                format!("{error} Retrying at {retry}.")
            } else {
                error
            }
        }
        Some("unavailable") => {
            let problem = &report["problem"];
            let remedy = match problem["refreshedBy"].as_str() {
                Some(command) => format!("Run {command} to refresh login."),
                None => "Sign in again.".into(),
            };
            match problem["kind"].as_str() {
                Some("no_quota") => value(&problem["detail"]),
                Some("expired") => format!(
                    "Login expired at {}. {remedy}",
                    value(&problem["expiresAt"])
                ),
                Some("rejected") => format!(
                    "Login rejected (HTTP {}). {remedy}",
                    value(&problem["status"])
                ),
                _ => "-".into(),
            }
        }
        _ => "-".into(),
    }
}

fn window_text(window: &Value) -> String {
    format!(
        "{}: {} used, {} remaining",
        value(&window["label"]),
        percent(&window["usedPct"]),
        percent(&window["remainingPct"]),
    )
}

fn balance_text(balance: &Value) -> String {
    format!(
        "{}: {} used, {} remaining, {} limit ({})",
        value(&balance["label"]),
        value(&balance["used"]),
        value(&balance["remaining"]),
        value(&balance["limit"]),
        value(&balance["unit"]),
    )
}

fn successful_at(entry: &Value) -> Option<&str> {
    if entry["report"]["status"] == "available" {
        entry["successfulAt"]
            .as_str()
            .or(entry["fetchedAt"].as_str())
    } else {
        entry["lastSuccessful"]["fetchedAt"].as_str()
    }
}

fn success_line(entry: &Value) -> String {
    successful_at(entry).map_or_else(
        || "No successful update".into(),
        |at| format!("Last successful: {at}"),
    )
}

fn summary(report: &Value) -> Vec<String> {
    let mut lines: Vec<_> = items(&report["windows"])
        .map(window_text)
        .chain(items(&report["balances"]).map(balance_text))
        .collect();
    if lines.is_empty() {
        lines.push("-".into());
    }
    lines
}

fn login_error(login: &Value) -> String {
    format!("{}: {}", value(&login["harness"]), reason(&login["report"]))
}

fn table(entries: &[Value], no_headers: bool) -> String {
    if entries.is_empty() {
        return "No usage reports returned".into();
    }
    let headers = [
        "REPORT ID",
        "SOURCE",
        "ACCOUNT",
        "STATUS",
        "USAGE",
        "FETCHED (LATEST ATTEMPT)",
    ];
    let mut rows = Vec::new();
    for entry in entries {
        let current = &entry["report"];
        let usage = if current["status"] == "available" {
            let mut usage = summary(current);
            usage.push(success_line(entry));
            usage
        } else {
            let mut usage = vec![reason(current)];
            usage.extend(items(&entry["loginErrors"]).map(login_error));
            usage.push(success_line(entry));
            if let Some(report) = entry["lastSuccessful"].get("report") {
                usage.extend(
                    summary(report)
                        .into_iter()
                        .map(|line| format!("Retained: {line}")),
                );
            }
            usage
        };
        for (i, line) in usage.into_iter().enumerate() {
            let mut row: [String; 6] = Default::default();
            if i == 0 {
                row[0] = value(&entry["id"]);
                row[1] = value(&entry["sourceLabel"]);
                row[2] = value(&entry["account"]["label"]);
                row[3] = value(&current["status"]);
                row[5] = value(&entry["fetchedAt"]);
            }
            row[4] = line;
            rows.push(row);
        }
    }
    let mut widths = headers.map(|header| if no_headers { 0 } else { header.len() });
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut out = Vec::new();
    let format_row = |row: [&str; 6]| {
        let mut line = String::new();
        for (index, cell) in row.into_iter().enumerate() {
            if index + 1 == row.len() {
                line.push_str(cell);
            } else {
                let _ = write!(line, "{cell:<width$}  ", width = widths[index]);
            }
        }
        line.trim_end().to_owned()
    };
    if !no_headers {
        out.push(format_row(headers));
    }
    out.extend(
        rows.iter()
            .map(|row| format_row(row.each_ref().map(String::as_str))),
    );
    out.join("\n")
}

fn inspect(entry: &Value) -> String {
    let current = &entry["report"];
    let mut lines = vec![
        format!("Report ID: {}", value(&entry["id"])),
        format!("Source: {}", value(&entry["sourceLabel"])),
        format!("Source ID: {}", value(&entry["sourceId"])),
        format!("Account: {}", value(&entry["account"]["label"])),
        format!("Status: {}", value(&current["status"])),
        format!("Latest attempt: {}", value(&entry["fetchedAt"])),
        success_line(entry),
    ];
    let details = if current["status"] == "available" {
        if let Some(deferred) = entry.get("refreshDeferred").filter(|v| v.is_object()) {
            lines.push(format!(
                "Refresh deferred: {} Retrying at {}.",
                value(&deferred["reason"]),
                value(&deferred["retryAt"]),
            ));
        }
        Some(current)
    } else {
        lines.push(format!("Reason: {}", reason(current)));
        entry["lastSuccessful"]
            .get("report")
            .inspect(|_| lines.push("Retained usage:".into()))
    };
    if let Some(report) = details {
        lines.push(format!("Plan: {}", value(&report["planLabel"])));
        lines.push("Windows:".into());
        let windows = items(&report["windows"]);
        append_rows(&mut lines, windows, |lines, window| {
            lines.push(format!(
                "  {} [{}]",
                window_text(window),
                value(&window["id"])
            ));
            lines.push(format!("    Resets: {}", value(&window["resetsAt"])));
            if let Some(at) = window["runsOutAt"].as_str() {
                lines.push(format!("    Runs out: {at}"));
            }
            if window["shortfallPct"].is_number() {
                lines.push(format!(
                    "    Shortfall: {}",
                    percent(&window["shortfallPct"])
                ));
            }
        });
        lines.push("Balances:".into());
        append_rows(&mut lines, items(&report["balances"]), |lines, balance| {
            lines.push(format!(
                "  {} [{}]",
                balance_text(balance),
                value(&balance["id"])
            ));
            lines.push(format!("    Resets: {}", value(&balance["resetsAt"])));
        });
        lines.push("Details:".into());
        append_rows(&mut lines, items(&report["details"]), |lines, detail| {
            lines.push(format!(
                "  {}: {}",
                value(&detail["label"]),
                value(&detail["value"])
            ));
        });
    }
    let errors = items(&entry["loginErrors"]);
    if errors.count() > 0 {
        lines.push("Login failures:".into());
        lines.extend(items(&entry["loginErrors"]).map(|login| format!("  {}", login_error(login))));
    }
    lines.join("\n")
}

fn append_rows<'a>(
    lines: &mut Vec<String>,
    mut entries: impl Iterator<Item = &'a Value>,
    mut row: impl FnMut(&mut Vec<String>, &Value),
) {
    let Some(first) = entries.next() else {
        lines.push("  -".into());
        return;
    };
    row(lines, first);
    for entry in entries {
        row(lines, entry);
    }
}
