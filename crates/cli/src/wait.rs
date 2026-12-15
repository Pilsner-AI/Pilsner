use crate::{
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, ensure};
use pilsner_client::{Client, FinishReply, FinishStatus};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::time::timeout;
use uuid::Uuid;

const PREVIEW_ITEMS: usize = 5;
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(2);
const PREVIEW_ITEM_BYTES: usize = 2048;

#[derive(clap::Args)]
pub(super) struct Wait {
    /// Exact agent ID, unique ID prefix or exact title.
    pub id: String,
    /// Seconds or a duration such as 30s, 2m or 1h30m. Does not stop the agent.
    #[arg(long,value_parser = parse_duration)]
    pub timeout: Option<Duration>,
}

pub(super) fn parse_duration(raw: &str) -> Result<Duration, String> {
    let invalid = || "expected a positive timeout, e.g. 30, 5m or 1h30m".to_string();
    let mut raw = raw.trim();
    let bare = raw.bytes().all(|v| v.is_ascii_digit());
    let mut total = 0_u64;
    while !raw.is_empty() {
        let end = raw.bytes().take_while(u8::is_ascii_digit).count();
        let value = raw[..end].parse::<u64>().map_err(|_| invalid())?;
        raw = &raw[end..];
        let factor = if bare {
            1
        } else {
            let unit = raw.as_bytes().first().ok_or_else(invalid)?;
            let factor = match unit {
                b's' => 1,
                b'm' => 60,
                b'h' => 3600,
                b'd' => 86400,
                _ => return Err(invalid()),
            };
            raw = &raw[1..];
            factor
        };
        total = total
            .checked_add(value.checked_mul(factor).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
    }
    if total == 0 {
        return Err(invalid());
    }
    if total > i32::MAX as u64 / 1000 {
        return Err("timeout exceeds 2147483 seconds".into());
    }
    Ok(Duration::from_secs(total))
}

pub(super) async fn settle(
    client: &mut Client,
    id: &str,
    timeout: Option<Duration>,
) -> Result<Value> {
    raw_reply(client.wait_for_finish(id, timeout).await?)
}

fn raw_reply(reply: FinishReply) -> Result<Value> {
    let mut snapshot = reply.final_agent.with_context(|| {
        reply
            .error
            .clone()
            .unwrap_or_else(|| "agent not found".into())
    })?;
    let mut result = if let Some(data) = snapshot.get_mut("pilsnerRecord") {
        data.take()
    } else {
        snapshot.clone()
    };
    ensure!(
        result["id"].is_string() && result["id"] == snapshot["id"],
        "invalid wait result"
    );
    result["status"] = json!(status_name(reply.status));
    result["lastMessage"] = json!(reply.last_message);
    if let Some(error) = reply.error {
        result["error"] = json!(error);
    }
    if result["status"] == "permission" {
        result["pendingPermissions"] = snapshot["pendingPermissions"].take();
    }
    Ok(result)
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    options: Wait,
    output: Output,
    quiet: bool,
    raw: bool,
) -> Result<()> {
    let raw = raw && !quiet;
    let result = run(home, host, &options, output, quiet, raw).await;
    result.map_err(|error| {
        if raw || matches!(output, Output::Table) {
            error
        } else {
            let code = error
                .downcast_ref::<WaitError>()
                .map_or("WAIT_FAILED", |error| error.code);
            RenderedError(structured(
                output,
                &json!({"error":{"code":code,"message":clean(&error.to_string(), PREVIEW_ITEM_BYTES)}}),
            ))
            .into()
        }
    })
}

#[derive(Debug)]
struct WaitError {
    code: &'static str,
    message: &'static str,
}

impl std::fmt::Display for WaitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for WaitError {}

fn lookup_error(detail: &str) -> WaitError {
    let detail = detail.to_ascii_lowercase();
    if detail.contains("ambiguous") {
        WaitError {
            code: "AMBIGUOUS_AGENT_ID",
            message: "Agent ID or title is ambiguous. Pass the full agent ID.",
        }
    } else if detail.contains("agent not found") || detail.contains("unknown agent") {
        WaitError {
            code: "AGENT_NOT_FOUND",
            message: "Agent not found. Use `pilsner ls` to list available agents.",
        }
    } else {
        WaitError {
            code: "WAIT_FAILED",
            message: "Host could not resolve the agent.",
        }
    }
}

async fn run(
    home: &Path,
    host: Option<&str>,
    options: &Wait,
    output: Output,
    quiet: bool,
    raw: bool,
) -> Result<()> {
    let target = options.id.trim();
    if !valid_id(target, 1024) {
        return Err(WaitError {
            code: "MISSING_AGENT_ID",
            message: "A valid agent identifier is required.",
        }
        .into());
    }
    let scope = Scope::from_env()?;
    let mut client = crate::connect(home, host).await?;
    let result = wait_view(
        &mut client,
        target,
        scope,
        host.is_some(),
        options.timeout,
        quiet,
        raw,
    )
    .await;
    let close = client.close().await;
    let value = result?;
    if quiet {
        println!("{}", value["agentId"].as_str().expect("validated agent ID"));
    } else if raw {
        crate::print_result(&value, true);
    } else if matches!(output, Output::Table) {
        println!(
            "{}  {}\n{}",
            value["agentId"].as_str().expect("validated agent ID"),
            value["status"].as_str().expect("known wait status"),
            value["message"].as_str().expect("formatted wait message"),
        );
    } else {
        println!("{}", structured(output, &value));
    }
    close
}

async fn wait_view(
    client: &mut Client,
    target: &str,
    scope: Scope,
    remote: bool,
    duration: Option<Duration>,
    quiet: bool,
    raw: bool,
) -> Result<Value> {
    scope.verify_host(&client.info, remote)?;
    let scoped = scope.is_bound();
    let exact = if scoped {
        ensure!(
            valid_id(target, 256),
            "use a full agent ID or prefix within the launch workspace"
        );
        ensure!(
            client.info["features"]["pilsnerScopedAgentLogs"] == true,
            "Update the host to use scoped agent wait"
        );
        let selected = timeout(
            PREVIEW_TIMEOUT,
            client.request("agent.logs.resolve", scope.request(json!({"id":target}))),
        )
        .await
        .context("launch workspace lookup timed out")?
        .map_err(|error| lookup_error(&error.to_string()))?;
        let exact = selected["id"]
            .as_str()
            .filter(|id| {
                valid_id(id, 256)
                    && id
                        .to_ascii_lowercase()
                        .starts_with(&target.to_ascii_lowercase())
            })
            .context("host returned an unrelated launch agent")?;
        Some(exact.to_owned())
    } else {
        None
    };

    let reply = client
        .wait_for_finish(exact.as_deref().unwrap_or(target), duration)
        .await?;
    if raw && !scoped {
        return raw_reply(reply);
    }
    let snapshot = reply
        .final_agent
        .as_ref()
        .ok_or_else(|| lookup_error(reply.error.as_deref().unwrap_or_default()))?;
    let id = snapshot["id"]
        .as_str()
        .filter(|id| valid_id(id, 1024) && exact.as_deref().is_none_or(|expected| expected == *id))
        .context("host did not return the resolved agent")?;
    if raw {
        return raw_reply(reply);
    }
    if quiet {
        return Ok(json!({"agentId":id}));
    }

    let mut message = match reply.status {
        FinishStatus::Idle => "Agent is idle.".to_owned(),
        FinishStatus::Timeout => {
            let reason = if let Some(duration) = duration {
                let seconds = duration.as_secs();
                let unit = if seconds == 1 { "second" } else { "seconds" };
                format!("Agent did not finish within {seconds} {unit}.")
            } else {
                "Agent wait timed out.".to_owned()
            };
            format!("{reason} Run `pilsner wait {id}` again to keep waiting.")
        }
        FinishStatus::Permission => {
            let kind = snapshot["pendingPermissions"][0]["kind"].as_str();
            match kind.filter(|kind| matches!(*kind, "tool" | "command" | "file_change" | "plan")) {
                Some(kind) => format!("Agent is waiting for permission: {kind}"),
                None => "Agent is waiting for permission".to_owned(),
            }
        }
        FinishStatus::Error => reply
            .error
            .as_deref()
            .map(|error| clean(error, PREVIEW_ITEM_BYTES))
            .filter(|error| !error.trim().is_empty())
            .unwrap_or_else(|| "Agent finished with error".to_owned()),
    };
    if matches!(reply.status, FinishStatus::Idle | FinishStatus::Timeout)
        && let Some(activity) = timeout(PREVIEW_TIMEOUT, recent_activity(client, id))
            .await
            .ok()
            .flatten()
    {
        message.push_str(&format!(
            "\nLast {PREVIEW_ITEMS} activity items:\n{activity}"
        ));
    }
    Ok(json!({"agentId":id,"status":status_name(reply.status),"message":message}))
}

fn status_name(status: FinishStatus) -> &'static str {
    match status {
        FinishStatus::Idle => "idle",
        FinishStatus::Permission => "permission",
        FinishStatus::Timeout => "timeout",
        FinishStatus::Error => "error",
    }
}

async fn recent_activity(client: &mut Client, id: &str) -> Option<String> {
    let request = Uuid::new_v4().to_string();
    let mut query = json!({"type":"fetch_agent_timeline_request","requestId":request,"agentId":id,
                           "projection":"projected","direction":"tail","limit":50});
    if client.info["features"]["pilsnerProjectedLogActivity"] == true {
        query["logActivity"] = json!(true);
    }
    client.send_session(query).await.ok()?;
    loop {
        let frame = client.recv().await.ok()?;
        let message = &frame["message"];
        let page = &message["payload"];
        if frame["type"] != "session" || page["requestId"] != request {
            continue;
        }
        if message["type"] != "fetch_agent_timeline_response"
            || page["agentId"] != id
            || page["projection"] != "projected"
            || !page["error"].is_null()
            || ["reset", "staleCursor", "gap"]
                .iter()
                .any(|key| page[*key] == true)
        {
            return None;
        }
        let mut latest = Vec::new();
        for entry in page["entries"].as_array()?.iter().rev() {
            let more = entry["additionalLogItems"]
                .as_array()
                .into_iter()
                .flatten()
                .rev();
            for item in more.chain(std::iter::once(&entry["item"])) {
                if let Some(text) = activity_text(item) {
                    latest.push(text);
                    if latest.len() == PREVIEW_ITEMS {
                        break;
                    }
                }
            }
            if latest.len() == PREVIEW_ITEMS {
                break;
            }
        }
        latest.reverse();
        return (!latest.is_empty()).then(|| latest.join("\n"));
    }
}

fn activity_text(item: &Value) -> Option<String> {
    let (prefix, field) = match item["type"].as_str()? {
        "user_message" => ("[You] ", "text"),
        "assistant_message" => ("", "text"),
        "reasoning" => ("[Thought] ", "text"),
        "error" => ("[Error] ", "message"),
        "tool_call" => {
            let name = item["name"]
                .as_str()
                .filter(|name| valid_id(name, 128))
                .unwrap_or("Tool");
            return Some(format!("[{name}]"));
        }
        "permission_requested" => return Some("[Permission] Requested".into()),
        "permission_resolved" => return Some("[Permission] Resolved".into()),
        _ => return None,
    };
    let text = clean(item[field].as_str()?, PREVIEW_ITEM_BYTES);
    (!text.trim().is_empty()).then(|| format!("{prefix}{text}"))
}

fn clean(text: &str, max: usize) -> String {
    text[..text.floor_char_boundary(max)]
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_matches_cli_units_and_never_wraps_the_server_timer() {
        for (input, seconds) in [("2", 2), (" 30s ", 30), ("1h30m", 5400), ("1d1m2s", 86462)] {
            assert_eq!(parse_duration(input), Ok(Duration::from_secs(seconds)));
        }
        for bad in [
            "",
            "0",
            "30ms",
            "-1",
            "2h3",
            "1ö",
            "25d",
            "18446744073709551615h",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }
}
