#[path = "codex_discovery.rs"]
mod discovery;
pub use discovery::{CodexSessionSummary, list_codex_sessions, list_codex_sessions_in_workspaces};
#[path = "codex_history.rs"]
mod history_read;
pub use history_read::{CodexHistoryTurn, read_codex_history, read_codex_import};

use crate::{LaunchRequest, Provider, ProviderError, codex_instructions, process};
use serde_json::{Value, json};
use std::{collections::HashSet, process::Stdio, time::Duration};
use tokio::{
    io::BufReader,
    process::{Child, ChildStdin, ChildStdout},
    time::timeout,
};

const MAX_TURNS: usize = 2000;
const PAGE: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexRewindEvidence {
    pub original_thread_id: String,
    pub thread_id: String,
    pub turns_before: u32,
    pub turns_after: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexRewindOutcome {
    Confirmed(CodexRewindEvidence),
    NoEffect { reason: String },
    Unknown { reason: String },
}

/// Rewind a Codex conversation into a fork. The source is never sent a rollback.
/// Only a confirmed result is safe to adopt; never blindly retry an unknown result.
pub async fn rewind_codex(
    request: LaunchRequest,
    num_turns: u32,
    expected_turns: Option<u32>,
) -> CodexRewindOutcome {
    let no_effect = |reason: &str| CodexRewindOutcome::NoEffect {
        reason: reason.into(),
    };
    if request.provider != Provider::Codex {
        return no_effect("Conversation rewind requires Codex");
    }
    if let Err(error) = crate::codex_controls::validate(&request) {
        return no_effect(&error.to_string());
    }
    if let Err(error) = codex_instructions::validate(&request) {
        return no_effect(&error.to_string());
    }
    let Some(source_id) = request.session_id.as_deref().filter(|id| valid_id(id)) else {
        return no_effect("A valid original Codex thread ID is required");
    };
    let count = num_turns as usize;
    if !(1..=MAX_TURNS).contains(&count)
        || expected_turns.is_some_and(|n| (n as usize) > MAX_TURNS || n < num_turns)
    {
        return no_effect("Invalid Codex rewind turn count");
    }
    let Ok((mut child, mut rpc)) = connect(&request) else {
        return no_effect("Could not start the configured Codex app-server");
    };
    let result = timeout(
        deadline(&request),
        perform(&mut rpc, &request, source_id, count, expected_turns),
    )
    .await;
    let outcome = match result {
        Ok(Ok(evidence)) => CodexRewindOutcome::Confirmed(evidence),
        Ok(Err(error)) => error.outcome(rpc.write_started),
        Err(_) if rpc.write_started => CodexRewindOutcome::Unknown {
            reason: "Codex did not verify the rewind before its deadline".into(),
        },
        Err(_) => no_effect("Codex did not complete rewind preflight before its deadline"),
    };
    // Never keep a second app-server around after the operation.
    disconnect(&mut child, rpc).await;
    outcome
}

/// Verify the caller's original Codex thread without issuing a write RPC.
pub async fn verify_codex_source(
    request: LaunchRequest,
    expected_turns: u32,
) -> std::result::Result<(), ProviderError> {
    if request.provider != Provider::Codex {
        return Err(ProviderError::Unsupported("Codex rewind verification"));
    }
    let id = request
        .session_id
        .as_deref()
        .filter(|id| valid_id(id))
        .ok_or_else(|| ProviderError::Protocol("A valid Codex thread ID is required".into()))?;
    if expected_turns as usize > MAX_TURNS {
        return Err(ProviderError::Protocol(
            "Invalid expected native turn count".into(),
        ));
    }
    let (mut child, mut rpc) = connect(&request)?;
    let result = timeout(deadline(&request), async {
        initialize(&mut rpc).await?;
        let (_, turns) = history(&mut rpc, id, None).await?;
        if turns.len() != expected_turns as usize {
            return Err(Failure::new(
                "Codex native turn count did not match the expected count",
            ));
        }
        Ok(())
    })
    .await;
    disconnect(&mut child, rpc).await;
    result
        .map_err(|_| ProviderError::Timeout)?
        .map_err(|error| ProviderError::Protocol(error.reason.into()))
}

fn deadline(request: &LaunchRequest) -> Duration {
    request
        .timeout
        .unwrap_or(Duration::from_secs(30))
        .min(Duration::from_secs(120))
}

fn connect(request: &LaunchRequest) -> std::result::Result<(Child, Rpc), ProviderError> {
    let mut child = process::spawn_provider(request, Stdio::null())?;
    let rpc = Rpc {
        input: child.stdin.take().expect("provider spawn pipes stdin"),
        output: BufReader::new(child.stdout.take().expect("provider spawn pipes stdout")),
        next_id: 1,
        write_started: false,
        history_budget: None,
    };
    Ok((child, rpc))
}

async fn disconnect(child: &mut Child, rpc: Rpc) {
    drop(rpc);
    if timeout(Duration::from_secs(1), child.wait()).await.is_err() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

struct Failure {
    reason: &'static str,
    first_write_rejected: bool,
}

impl Failure {
    fn new(reason: &'static str) -> Self {
        Self {
            reason,
            first_write_rejected: false,
        }
    }
    fn outcome(self, wrote: bool) -> CodexRewindOutcome {
        if wrote && !self.first_write_rejected {
            CodexRewindOutcome::Unknown {
                reason: self.reason.into(),
            }
        } else {
            CodexRewindOutcome::NoEffect {
                reason: self.reason.into(),
            }
        }
    }
}

type Result<T> = std::result::Result<T, Failure>;

struct Rpc {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
    write_started: bool,
    history_budget: Option<usize>,
}

impl Rpc {
    async fn request(&mut self, method: &str, params: Value, mutates: bool) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let first_write = mutates && !self.write_started;
        // A partial stdin write can still deliver a complete JSON line; treat any
        // transport failure from this point forward as an unknown outcome.
        self.write_started |= mutates;
        process::write_json(
            &mut self.input,
            &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
        )
        .await
        .map_err(|_| Failure::new("Codex app-server write failed"))?;
        let mut line = Vec::new();
        for _ in 0..1024 {
            line.clear();
            process::read_line(&mut self.output, &mut line)
                .await
                .map_err(|_| Failure::new("Codex app-server response could not be read"))?;
            if line.is_empty() {
                return Err(Failure::new("Codex app-server disconnected"));
            }
            if let Some(remaining) = &mut self.history_budget {
                *remaining = remaining.checked_sub(line.len()).ok_or_else(|| {
                    Failure::new("Codex history exceeded the response byte limit")
                })?;
                if !line.ends_with(b"\n") {
                    return Err(Failure::new("Codex history response was truncated"));
                }
            }
            let frame: Value = serde_json::from_slice(&line)
                .map_err(|_| Failure::new("Codex app-server returned invalid JSON"))?;
            if frame.get("method").is_some() || frame["id"].as_u64() != Some(id) {
                continue;
            }
            match (frame.get("result"), frame.get("error")) {
                (Some(value), None) if value.is_object() => return Ok(value.clone()),
                (None, Some(error)) if error.is_object() => {
                    let code = error["code"].as_i64();
                    let unsupported = error["message"]
                        .as_str()
                        .is_some_and(|s| s.contains("unknown variant") && s.contains(method));
                    return Err(Failure {
                        reason: if mutates {
                            "Codex rejected the rewind request"
                        } else {
                            "Codex rejected a rewind verification request"
                        },
                        first_write_rejected: first_write
                            && (matches!(code, Some(-32602..=-32600)) || unsupported),
                    });
                }
                _ => return Err(Failure::new("Codex app-server returned an invalid reply")),
            }
        }
        Err(Failure::new("Codex app-server exceeded the reply limit"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum History {
    Legacy,
    Paginated,
}

async fn initialize(rpc: &mut Rpc) -> Result<Value> {
    let initialized = rpc.request("initialize", json!({
        "clientInfo":{"name":"pilsner","title":"Pilsner","version":env!("CARGO_PKG_VERSION")},
        "capabilities":{"experimentalApi":true,"mcpServerOpenaiFormElicitation":true}
    }), false).await?;
    process::write_json(
        &mut rpc.input,
        &json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    )
    .await
    .map_err(|_| Failure::new("Could not initialize Codex rewind session"))?;
    Ok(initialized)
}

async fn perform(
    rpc: &mut Rpc,
    request: &LaunchRequest,
    source_id: &str,
    count: usize,
    expected: Option<u32>,
) -> Result<CodexRewindEvidence> {
    let initialized = initialize(rpc).await?;
    let (mode, original) = history(rpc, source_id, None).await?;
    if count > original.len() || expected.is_some_and(|n| n as usize != original.len()) {
        return Err(Failure::new(
            "Codex native turn count did not match the requested rewind",
        ));
    }
    let cut = original.len() - count;
    let bounded = mode == History::Paginated || newer_codex(&initialized["userAgent"]);
    let mut params = json!({"threadId":source_id,"cwd":request.cwd,"model":request.model,"serviceTier":null,"excludeTurns":true,"persistExtendedHistory":true});
    crate::codex_controls::add_service_tier(&mut params, request);
    if let Some(extra) = codex_instructions::custom(request) {
        let result = rpc
            .request(
                "config/read",
                codex_instructions::config_params(request),
                false,
            )
            .await
            .map_err(|_| Failure::new(codex_instructions::CONFIG_FAILED))?;
        let instructions = codex_instructions::resolved(extra, &result)
            .ok_or_else(|| Failure::new(codex_instructions::CONFIG_FAILED))?;
        params["developerInstructions"] = Value::String(instructions);
    }
    if bounded {
        params["beforeTurnId"] = json!(original[cut]);
    }
    let fork = rpc.request("thread/fork", params, true).await?;
    let fork_id = fork["thread"]["id"]
        .as_str()
        .filter(|id| valid_id(id) && *id != source_id)
        .ok_or_else(|| Failure::new("Codex did not return a distinct fork ID"))?;
    check_lineage(&fork["thread"], source_id)?;
    if !bounded {
        let (_, fork_turns) = history(rpc, fork_id, Some(source_id)).await?;
        if fork_turns != original {
            return Err(Failure::new("Codex fork does not match the original turns"));
        }
        let reply = rpc
            .request(
                "thread/rollback",
                json!({"threadId":fork_id,"numTurns":count}),
                true,
            )
            .await?;
        check_id(&reply["thread"], fork_id)?;
        check_lineage(&reply["thread"], source_id)?;
    }
    let (_, retained) = history(rpc, fork_id, Some(source_id)).await?;
    if retained != original[..cut] {
        return Err(Failure::new(
            "Codex did not retain the expected turn prefix",
        ));
    }
    let (_, unchanged) = history(rpc, source_id, None).await?;
    if unchanged != original {
        return Err(Failure::new(
            "Original Codex conversation changed during the rewind",
        ));
    }
    Ok(CodexRewindEvidence {
        original_thread_id: source_id.into(),
        thread_id: fork_id.into(),
        turns_before: original.len() as u32,
        turns_after: cut as u32,
    })
}

async fn history(rpc: &mut Rpc, id: &str, source: Option<&str>) -> Result<(History, Vec<String>)> {
    let metadata = rpc
        .request(
            "thread/read",
            json!({"threadId":id,"includeTurns":false}),
            false,
        )
        .await?;
    let thread = &metadata["thread"];
    check_id(thread, id)?;
    check_idle(thread)?;
    if let Some(source) = source {
        check_lineage(thread, source)?;
    }
    let mode = match thread.get("historyMode") {
        None => History::Legacy,
        Some(mode) if mode == "legacy" => History::Legacy,
        Some(mode) if mode == "paginated" => History::Paginated,
        _ => return Err(Failure::new("Codex returned an unsupported history mode")),
    };
    let mut seen = HashSet::new();
    let mut turns = Vec::new();
    if mode == History::Legacy {
        let history = rpc
            .request(
                "thread/read",
                json!({"threadId":id,"includeTurns":true}),
                false,
            )
            .await?;
        let thread = &history["thread"];
        check_id(thread, id)?;
        check_idle(thread)?;
        if let Some(source) = source {
            check_lineage(thread, source)?;
        }
        add_turns(&thread["turns"], &mut turns, &mut seen)?;
    } else {
        let mut seen_cursors = HashSet::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params =
                json!({"threadId":id,"sortDirection":"asc","itemsView":"notLoaded","limit":PAGE});
            if let Some(cursor) = cursor {
                params["cursor"] = json!(cursor);
            }
            let page = rpc.request("thread/turns/list", params, false).await?;
            add_turns(&page["data"], &mut turns, &mut seen)?;
            match page.get("nextCursor") {
                None | Some(Value::Null) => break,
                Some(Value::String(next))
                    if valid_id(next)
                        && seen_cursors.len() < MAX_TURNS / PAGE + 1
                        && seen_cursors.insert(next.clone()) =>
                {
                    cursor = Some(next.clone())
                }
                _ => return Err(Failure::new("Codex history pagination exceeded its limits")),
            }
        }
    }
    Ok((mode, turns))
}

fn add_turns(value: &Value, turns: &mut Vec<String>, seen: &mut HashSet<String>) -> Result<()> {
    let rows = value
        .as_array()
        .ok_or_else(|| Failure::new("Codex did not return ordered native turns"))?;
    if rows.len() + turns.len() > MAX_TURNS {
        return Err(Failure::new(
            "Codex native history exceeds the rewind turn limit",
        ));
    }
    for row in rows {
        let id = row["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or_else(|| Failure::new("Codex history does not identify every native turn"))?;
        if !seen.insert(id.to_owned()) {
            return Err(Failure::new("Codex history repeated a native turn"));
        }
        if row["status"] == "inProgress" || row["status"] == "running" {
            return Err(Failure::new("Codex conversation has a turn in progress"));
        }
        turns.push(id.to_owned());
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
}

fn check_id(thread: &Value, id: &str) -> Result<()> {
    if thread["id"].as_str() == Some(id) {
        Ok(())
    } else {
        Err(Failure::new("Codex returned a different thread ID"))
    }
}

fn check_lineage(thread: &Value, source: &str) -> Result<()> {
    match thread.get("forkedFromId") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(parent)) if parent == source => Ok(()),
        _ => Err(Failure::new(
            "Codex fork ancestry does not match the original thread",
        )),
    }
}

fn check_idle(thread: &Value) -> Result<()> {
    if thread["status"]["type"] == "active" {
        Err(Failure::new("Codex conversation is active"))
    } else {
        Ok(())
    }
}

fn newer_codex(user_agent: &Value) -> bool {
    user_agent
        .as_str()
        .into_iter()
        .flat_map(|value| value.split(|ch: char| !ch.is_ascii_digit() && ch != '.'))
        .filter_map(|token| {
            let mut parts = token.split('.');
            Some((
                parts.next()?.parse::<u32>().ok()?,
                parts.next()?.parse::<u32>().ok()?,
                parts.next()?.parse::<u32>().ok()?,
            ))
        })
        .next()
        .is_some_and(|version| version >= (0, 156, 0))
}
