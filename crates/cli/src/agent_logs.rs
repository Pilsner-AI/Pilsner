//! Bounded projected history and same-agent live logs.
use crate::{
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, ValueEnum};
use pilsner_client::{AgentStreamDisconnected, Client};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
    time::Duration,
};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

const LOG_ACTIVITY_FEATURE: &str = "pilsnerProjectedLogActivity";
const DEFAULT_TAIL: usize = 250;
const MAX_TAIL: u16 = 1000;
const PAGE_LIMIT: u16 = 100;
const MAX_PAGES: usize = 50;
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Args)]
pub(super) struct Logs {
    /// Agent ID or unique prefix.
    id: String,
    /// Read legacy raw events after this sequence.
    #[arg(long, value_parser = clap::value_parser!(i64).range(0..),
        conflicts_with_all = ["follow", "tail", "filter", "since"])]
    after: Option<i64>,
    /// Follow live updates for this exact agent until interrupted.
    #[arg(short, long)]
    follow: bool,
    /// Show at most this many recent entries.
    #[arg(long, value_parser = clap::value_parser!(u16).range(0..=MAX_TAIL.into()))]
    tail: Option<u16>,
    /// Filter projected activity.
    #[arg(long, value_enum, ignore_case = true)]
    filter: Option<Filter>,
    /// Show entries at or after an RFC 3339 timestamp.
    #[arg(long, value_name = "TIMESTAMP")]
    since: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Filter {
    Text,
    #[value(alias = "tool", alias = "tool-call")]
    Tools,
    #[value(alias = "permission")]
    Permissions,
    Errors,
    UserMessage,
    AssistantMessage,
    Reasoning,
}

#[derive(Clone, Copy)]
pub(super) struct Format {
    pub output: Output,
    pub quiet: bool,
    pub raw_json: bool,
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    options: Logs,
    format: Format,
) -> Result<()> {
    run(home, host, options, format).await.map_err(|e| {
        if matches!(format.output, Output::Json) {
            RenderedError(structured(
                format.output,
                &json!({"error":{"code":"AGENT_LOGS_FAILED","message":e.to_string()}}),
            ))
            .into()
        } else {
            e
        }
    })
}

async fn run(home: &Path, host: Option<&str>, options: Logs, format: Format) -> Result<()> {
    ensure!(
        !format.quiet && !matches!(format.output, Output::Yaml),
        "agent logs supports table and JSON output"
    );
    let target = options.id.trim();
    ensure!(valid_id(target, 256), "invalid agent ID or prefix");
    ensure!(
        options
            .since
            .as_ref()
            .is_none_or(|since| since.len() <= 80 && !since.chars().any(char::is_control)),
        "invalid --since timestamp"
    );
    let scope = Scope::from_env()?;
    let mut client = crate::connect(home, host).await?;
    let result = read(&mut client, target, scope, home, host, &options, format).await;
    let _ = client.close().await;
    result
}

async fn read(
    client: &mut Client,
    target: &str,
    scope: Scope,
    home: &Path,
    host: Option<&str>,
    options: &Logs,
    format: Format,
) -> Result<()> {
    let scoped = scope.is_bound();
    scope.verify_host(&client.info, host.is_some())?;
    let raw = options.after.is_some()
        || (format.raw_json
            && !options.follow
            && options.tail.is_none()
            && options.filter.is_none()
            && options.since.is_none());
    let resolved = if client.info["features"]["pilsnerScopedAgentLogs"] == true {
        let mut args = json!({"id":target});
        if let Some(since) = &options.since {
            args["since"] = json!(since);
        }
        client
            .request("agent.logs.resolve", scope.request(args))
            .await?
    } else {
        ensure!(
            raw && !scoped && full_id(target),
            "Update the host to use scoped or projected agent logs"
        );
        json!({"id":target})
    };
    let id = resolved["id"]
        .as_str()
        .filter(|id| {
            valid_id(id, 256)
                && id
                    .to_ascii_lowercase()
                    .starts_with(&target.to_ascii_lowercase())
        })
        .context("host returned an unrelated agent")?;
    if raw {
        let after = options.after.unwrap_or(0);
        let value = client
            .request("agent.logs", json!({"id":id,"after":after}))
            .await?;
        ensure!(
            value
                .as_array()
                .is_some_and(|rows| rows.iter().all(|row| row["agentId"] == id)),
            "host returned an unrelated agent log"
        );
        crate::print_result(&value, matches!(format.output, Output::Json));
        return Ok(());
    }

    let since = resolved["since"].as_str();
    ensure!(
        options.since.is_none() || since.is_some(),
        "host did not validate --since"
    );
    let log_activity = client.info["features"][LOG_ACTIVITY_FEATURE] == true;
    let (items, mut cursor, epoch) = history(client, id, options, since, log_activity).await?;
    let json = matches!(format.output, Output::Json);
    if options.follow {
        for item in &items {
            print_item(item, json)?;
        }
        if log_activity {
            let epoch = epoch.context("missing timeline epoch")?;
            let mut cursor = json!({"epoch":epoch,"seq":cursor});
            let follow = follow_activity(client, home, host, id, &mut cursor, |item, timestamp| {
                if selected(item, timestamp, options.filter, since) {
                    print_item(item, json)?;
                }
                Ok(())
            });
            return tokio::select! {
                result = follow => result,
                signal = tokio::signal::ctrl_c() => { signal?; Ok(()) },
            };
        }
        loop {
            let read = client.stream_agent(id, &mut cursor, |row| {
                if row["kind"] == "rewind" {
                    bail!("timeline changed while following; run logs again");
                }
                let Some(item) = live_item(row) else {
                    return Ok(());
                };
                if selected(&item, &row["at"], options.filter, since) {
                    print_item(&item, json)?;
                }
                Ok(())
            });
            tokio::select! {
                result = read => { result?; }
                signal = tokio::signal::ctrl_c() => { signal?; return Ok(()) }
            }
            // The existing stream ends on settlement. Keep watching the same ID for later turns.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                signal = tokio::signal::ctrl_c() => { signal?; return Ok(()) }
            }
        }
    } else if json {
        println!("{}", json!({"agentId":id,"items":items}));
    } else if items.is_empty() && options.tail != Some(0) {
        println!("No activity to display.");
    } else {
        for item in items {
            print_item(&item, false)?;
        }
    }
    Ok(())
}

fn full_id(id: &str) -> bool {
    id.strip_prefix("agt_")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        || (id.len() == 36 && Uuid::parse_str(id).is_ok())
}

async fn page(
    client: &mut Client,
    id: &str,
    cursor: Option<&Value>,
    direction: &str,
    log_activity: bool,
    limit: u16,
    deadline: Instant,
) -> Result<Value> {
    let request_id = Uuid::new_v4().to_string();
    let projection = if direction == "after" {
        "canonical"
    } else {
        "projected"
    };
    let mut query = json!({"type":"fetch_agent_timeline_request","agentId":id,
        "requestId":request_id,"projection":projection,"direction":direction,"limit":limit});
    if log_activity {
        query["logActivity"] = json!(true);
    }
    if let Some(cursor) = cursor {
        query["cursor"] = cursor.clone();
    }
    timeout_at(deadline, async {
        client
            .send_session(query)
            .await
            .context(AgentStreamDisconnected)?;
        loop {
            let mut frame = client.recv().await.context(AgentStreamDisconnected)?;
            if frame["type"] != "session" || frame["message"]["payload"]["requestId"] != request_id
            {
                continue;
            }
            let message = &mut frame["message"];
            let body = &message["payload"];
            match message["type"].as_str() {
                Some("error" | "rpc_error") => bail!("host refused the resolved agent timeline"),
                Some("fetch_agent_timeline_response") => {
                    if body["error"].is_string() {
                        bail!("host could not read the resolved agent timeline");
                    }
                    ensure!(
                        body["agentId"] == id && body["projection"] == projection,
                        "host returned an unrelated timeline"
                    );
                    ensure!(
                        !["reset", "staleCursor", "gap"]
                            .iter()
                            .any(|key| body[*key] == true),
                        "timeline changed while reading; run logs again"
                    );
                    return Ok(message["payload"].take());
                }
                _ => {}
            }
        }
    })
    .await
    .context("agent timeline request timed out")?
}

async fn history(
    client: &mut Client,
    id: &str,
    options: &Logs,
    since: Option<&str>,
    log_activity: bool,
) -> Result<(Vec<Value>, i64, Option<String>)> {
    let tail =
        options
            .tail
            .map(usize::from)
            .unwrap_or(if options.follow { 10 } else { DEFAULT_TAIL });
    if tail == 0 && !options.follow {
        return Ok((vec![], 0, None));
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut items = Vec::new();
    let mut cursor: Option<Value> = None;
    let mut epoch: Option<String> = None;
    let mut high = 0;
    let mut bytes = 0;
    for _ in 0..MAX_PAGES {
        let limit = if tail == 0 { 1 } else { PAGE_LIMIT };
        let direction = if cursor.is_some() { "before" } else { "tail" };
        let page = page(
            client,
            id,
            cursor.as_ref(),
            direction,
            log_activity,
            limit,
            deadline,
        )
        .await?;
        let at = page["epoch"]
            .as_str()
            .filter(|epoch| !epoch.is_empty())
            .context("missing timeline epoch")?;
        if let Some(epoch) = &epoch {
            ensure!(
                at == epoch,
                "timeline changed while reading; run logs again"
            );
        } else {
            epoch = Some(at.to_owned());
            high = page["window"]["maxSeq"]
                .as_i64()
                .filter(|n| *n >= 0)
                .context("invalid timeline head")?;
        }
        if tail == 0 {
            return Ok((items, high, epoch));
        }
        let rows = page["entries"]
            .as_array()
            .context("invalid timeline entries")?;
        let before_seq = cursor
            .as_ref()
            .and_then(|c| c["seq"].as_i64())
            .unwrap_or(high.saturating_add(1));
        let mut prev = before_seq;
        'entries: for entry in rows.iter().rev() {
            let first = entry["seqStart"]
                .as_i64()
                .context("invalid timeline entry sequence")?;
            let last = entry["seqEnd"]
                .as_i64()
                .context("invalid timeline entry sequence")?;
            ensure!(
                first > 0 && first <= last && last < prev,
                "invalid timeline entry sequence"
            );
            prev = first;
            for item in log_items(entry)?.rev() {
                if selected(item, &entry["timestamp"], options.filter, since) {
                    bytes += serde_json::to_vec(item)?.len();
                    ensure!(
                        bytes <= MAX_BYTES,
                        "agent history exceeds 8 MiB; choose a smaller --tail"
                    );
                    items.push(item.clone());
                    if items.len() == tail {
                        break 'entries;
                    }
                }
            }
        }
        if items.len() == tail || page["hasOlder"] == false {
            items.reverse();
            return Ok((items, high, epoch));
        }
        let next = &page["startCursor"];
        ensure!(
            next["epoch"] == at
                && next["seq"]
                    .as_i64()
                    .is_some_and(|n| n > 0 && n <= prev && n < before_seq),
            "invalid timeline cursor"
        );
        cursor = Some(next.clone());
    }
    bail!("agent history reached the scan limit; narrow the request")
}

async fn follow_activity(
    client: &mut Client,
    home: &Path,
    host: Option<&str>,
    id: &str,
    cursor: &mut Value,
    mut emit: impl FnMut(&Value, &Value) -> Result<()>,
) -> Result<()> {
    let server = client.info["serverId"]
        .as_str()
        .context("missing stream host identity")?
        .to_owned();
    let backoff = [100, 250, 500, 1_000, 2_000, 4_000];
    let mut delays = backoff.into_iter();
    loop {
        let page = match page(
            client,
            id,
            Some(cursor),
            "after",
            true,
            PAGE_LIMIT,
            Instant::now() + Duration::from_secs(30),
        )
        .await
        {
            Ok(page) => page,
            Err(error) if error.is::<AgentStreamDisconnected>() => {
                crate::stream::reconnect(client, home, host, &server, &mut delays).await?;
                ensure!(
                    client.info["features"][LOG_ACTIVITY_FEATURE] == true,
                    "host no longer supports projected agent log follow"
                );
                continue;
            }
            Err(error) => return Err(error),
        };
        delays = backoff.into_iter();
        let more = follow_page(&page, cursor, &mut emit)?;
        if !more {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

fn log_items(entry: &Value) -> Result<impl DoubleEndedIterator<Item = &Value>> {
    let primary = &entry["item"];
    let more = match entry.get("additionalLogItems") {
        None => &[][..],
        Some(Value::Array(more))
            if entry["seqStart"] == entry["seqEnd"]
                && primary["type"] == "tool_call"
                && !more.is_empty()
                && more.iter().all(|item| item["type"] == "tool_call") =>
        {
            more.as_slice()
        }
        _ => bail!("invalid additional timeline items"),
    };
    Ok(std::iter::once(primary).chain(more))
}

fn follow_page(
    page: &Value,
    cursor: &mut Value,
    mut emit: impl FnMut(&Value, &Value) -> Result<()>,
) -> Result<bool> {
    ensure!(
        page["epoch"] == cursor["epoch"],
        "timeline changed while following; run logs again"
    );
    let after = cursor["seq"].as_i64().context("invalid log cursor")?;
    let head = page["window"]["maxSeq"]
        .as_i64()
        .filter(|seq| *seq >= after)
        .context("invalid timeline head")?;
    let entries = page["entries"]
        .as_array()
        .context("invalid timeline entries")?;
    let more = page["hasNewer"]
        .as_bool()
        .context("invalid timeline page")?;
    let end = &page["endCursor"];
    if end.is_null() {
        ensure!(
            entries.is_empty() && !more && after == head,
            "timeline page did not advance"
        );
        return Ok(false);
    }
    let last = end["seq"]
        .as_i64()
        .filter(|seq| *seq > after && *seq <= head)
        .context("invalid timeline cursor")?;
    ensure!(
        end["epoch"] == cursor["epoch"] && more == (last < head),
        "invalid timeline cursor"
    );
    let mut previous = after;
    for entry in entries {
        let first = entry["seqStart"]
            .as_i64()
            .context("invalid timeline entry sequence")?;
        let seq = entry["seqEnd"]
            .as_i64()
            .context("invalid timeline entry sequence")?;
        ensure!(
            first > previous && first == seq && seq <= last,
            "invalid timeline entry sequence"
        );
        let _ = log_items(entry)?;
        previous = seq;
    }
    for entry in entries {
        for item in log_items(entry)? {
            emit(item, &entry["timestamp"])?;
        }
    }
    *cursor = end.clone();
    Ok(more)
}

fn selected(item: &Value, timestamp: &Value, filter: Option<Filter>, since: Option<&str>) -> bool {
    let kind = item["type"].as_str().unwrap_or_default();
    let condition = match filter {
        None => !kind.is_empty(),
        Some(Filter::Text) => matches!(kind, "user_message" | "assistant_message" | "reasoning"),
        Some(Filter::Tools) => kind == "tool_call",
        Some(Filter::Permissions) => matches!(kind, "permission_requested" | "permission_resolved"),
        Some(Filter::Errors) => kind == "error",
        Some(Filter::UserMessage) => kind == "user_message",
        Some(Filter::AssistantMessage) => kind == "assistant_message",
        Some(Filter::Reasoning) => kind == "reasoning",
    };
    condition
        && since.is_none_or(|min| {
            timestamp
                .as_str()
                .and_then(utc_key)
                .is_some_and(|ts| utc_key(min).is_some_and(|from| ts >= from))
        })
}

// The host normalizes the selector to UTC; stored events are also UTC.
fn utc_key(value: &str) -> Option<(&str, u32)> {
    let timestamp = value.strip_suffix('Z')?;
    let whole = timestamp.get(..19)?;
    let fraction = timestamp.get(19..)?;
    let nanos = if fraction.is_empty() {
        0
    } else {
        let digits = fraction.strip_prefix('.')?;
        if !(1..=9).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u32>().ok()? * 10u32.pow(9 - digits.len() as u32)
    };
    Some((whole, nanos))
}

fn live_item(row: &Value) -> Option<Value> {
    let kind = match row["kind"].as_str()? {
        "user_message" => "user_message",
        "text_delta" | "assistant_message" => "assistant_message",
        "reasoning_delta" => "reasoning",
        "notification" => {
            let level = row["data"]["level"].as_str()?;
            let message = row["data"]["message"].as_str()?;
            return matches!(level, "info" | "warning" | "error")
                .then(|| json!({"type":"notification","level":level,"message":message}));
        }
        "failed" | "interrupted" | "steer_uncertain" => {
            return Some(json!({"type":"error","message":row["data"]["message"]}));
        }
        _ => return None,
    };
    Some(json!({"type":kind,"text":row["data"]["text"]}))
}

fn print_item(item: &Value, json: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, "{item}")?;
    } else {
        let (prefix, field) = match item["type"].as_str() {
            Some("user_message") => ("[You] ", "text"),
            Some("assistant_message") => ("", "text"),
            Some("reasoning") => ("[Thought] ", "text"),
            Some("error") => ("[Error] ", "message"),
            Some("notification") => match item["level"].as_str() {
                Some("info") => ("[Info] ", "message"),
                Some("warning") => ("[Warning] ", "message"),
                Some("error") => ("[Error] ", "message"),
                _ => return Ok(()),
            },
            Some("tool_call") => {
                let name = terminal_text(item["name"].as_str().unwrap_or("Tool"));
                let status = terminal_text(item["status"].as_str().unwrap_or("unknown"));
                writeln!(out, "[{name}] {status}")?;
                return Ok(out.flush()?);
            }
            Some("permission_requested") => {
                let kind = match item["kind"].as_str() {
                    Some("command") => "command",
                    Some("file_change") => "file change",
                    _ => "tool",
                };
                writeln!(out, "[Permission] Requested: {kind}")?;
                return Ok(out.flush()?);
            }
            Some("permission_resolved") => {
                let choice = match item["choice"].as_str() {
                    Some("allow_once") => "allowed once",
                    Some("deny") => "denied",
                    Some("cancel") => "cancelled",
                    _ => "resolved",
                };
                writeln!(out, "[Permission] {choice}")?;
                return Ok(out.flush()?);
            }
            _ => return Ok(()),
        };
        if let Some(text) = item[field].as_str() {
            let text = terminal_text(text);
            writeln!(out, "{prefix}{text}")?;
        }
    }
    out.flush()?;
    Ok(())
}

fn terminal_text(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}
