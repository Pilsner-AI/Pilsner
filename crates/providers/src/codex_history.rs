use super::{
    Failure, History, LaunchRequest, Provider, ProviderError, Result, Rpc, check_id, connect,
    deadline, initialize, valid_id,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use tokio::time::{Instant, timeout_at};

const TURN_LIMIT: usize = 256;
const ITEM_LIMIT: usize = 2 * TURN_LIMIT;
const PAGE_SIZE: usize = 64;
const PAGE_LIMIT: usize = 32;
const TEXT_LIMIT: usize = 64 * 1024;
const TOTAL_TEXT_LIMIT: usize = 1024 * 1024;
const RESPONSE_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexHistoryTurn {
    pub id: String,
    pub prompt: String,
    pub response: String,
}

/// Read a saved Codex thread without resuming it or submitting a turn.
/// A result contains only complete, unambiguous plain text turns, oldest first.
pub async fn read_codex_history(
    request: LaunchRequest,
) -> std::result::Result<Vec<CodexHistoryTurn>, ProviderError> {
    if request.provider != Provider::Codex {
        return Err(ProviderError::Unsupported("Codex history"));
    }
    let id = request
        .session_id
        .as_deref()
        .filter(|id| valid_id(id))
        .ok_or_else(|| {
            ProviderError::Protocol("A valid saved Codex thread ID is required".into())
        })?;
    let expires = Instant::now() + deadline(&request);
    let (mut child, mut rpc) = connect(&request)?;
    rpc.history_budget = Some(RESPONSE_LIMIT);
    let result = timeout_at(expires, read(&mut rpc, id)).await;
    drop(rpc);
    let _ = child.start_kill();
    let _ = timeout_at(expires, child.wait()).await;
    result
        .map_err(|_| ProviderError::Timeout)?
        .map_err(|error| ProviderError::Protocol(error.reason.into()))
}

async fn read(rpc: &mut Rpc, id: &str) -> Result<Vec<CodexHistoryTurn>> {
    initialize(rpc).await?;
    let mode = metadata(rpc, id).await?;
    let mut collector = Collector::default();
    if mode == History::Legacy {
        let result = rpc
            .request(
                "thread/read",
                json!({"threadId":id,"includeTurns":true}),
                false,
            )
            .await?;
        let thread = &result["thread"];
        if thread_mode(thread, id)? != mode {
            return Err(Failure::new("Codex history mode changed while reading"));
        }
        let turns = entries(&thread["turns"], TURN_LIMIT)?;
        for turn in turns {
            let turn_id = completed_turn(turn)?;
            let items = entries(&turn["items"], 2)?;
            collector.push(turn_id, items)?;
        }
    } else {
        let turns = pages(rpc, id, "thread/turns/list", TURN_LIMIT).await?;
        let items = pages(rpc, id, "thread/items/list", ITEM_LIMIT).await?;
        // Every declared turn must have exactly its two complete items, in order.
        // Cross-checking both lists also detects omitted turns and partial pages.
        let (pairs, remainder) = items.as_chunks::<2>();
        if !remainder.is_empty() || pairs.len() != turns.len() {
            return Err(Failure::new("Codex history has unmatched turn items"));
        }
        for (turn, pair) in turns.iter().zip(pairs) {
            let turn_id = completed_turn(turn)?;
            if pair.iter().any(|row| {
                row["turnId"].as_str() != Some(turn_id)
                    || row["completedAtMs"].as_i64().is_none_or(|at| at < 0)
            }) {
                return Err(Failure::new(
                    "Codex returned unmatched or incomplete turn items",
                ));
            }
            collector.push_pair(turn_id, &pair[0]["item"], &pair[1]["item"])?;
        }
    }
    if metadata(rpc, id).await? != mode {
        return Err(Failure::new("Codex history mode changed while reading"));
    }
    Ok(collector.turns)
}

async fn metadata(rpc: &mut Rpc, id: &str) -> Result<History> {
    let result = rpc
        .request(
            "thread/read",
            json!({"threadId":id,"includeTurns":false}),
            false,
        )
        .await?;
    thread_mode(&result["thread"], id)
}

fn thread_mode(thread: &Value, id: &str) -> Result<History> {
    check_id(thread, id)?;
    if !thread["status"].is_null()
        && !matches!(
            thread["status"]["type"].as_str(),
            Some("idle" | "notLoaded")
        )
    {
        return Err(Failure::new(
            "Codex history requires an idle or unloaded thread",
        ));
    }
    match thread.get("historyMode") {
        None => Ok(History::Legacy),
        Some(mode) if mode == "legacy" => Ok(History::Legacy),
        Some(mode) if mode == "paginated" => Ok(History::Paginated),
        _ => Err(Failure::new("Codex returned an unsupported history mode")),
    }
}

fn entries(value: &Value, limit: usize) -> Result<&[Value]> {
    value
        .as_array()
        .filter(|rows| rows.len() <= limit)
        .map(Vec::as_slice)
        .ok_or_else(|| Failure::new("Codex history exceeded an entry limit or omitted entries"))
}

async fn pages(rpc: &mut Rpc, thread: &str, method: &str, limit: usize) -> Result<Vec<Value>> {
    let mut result = Vec::new();
    let mut cursors = HashSet::new();
    let mut cursor = None;
    for _ in 0..PAGE_LIMIT {
        let mut params = json!({"threadId":thread,"sortDirection":"asc","limit":PAGE_SIZE});
        if method == "thread/turns/list" {
            params["itemsView"] = json!("notLoaded");
        }
        if let Some(cursor) = cursor {
            params["cursor"] = cursor;
        }
        let mut response = rpc.request(method, params, false).await?;
        let page = response["data"]
            .as_array_mut()
            .filter(|page| page.len() <= PAGE_SIZE && page.len() + result.len() <= limit)
            .ok_or_else(|| {
                Failure::new("Codex history page exceeded its entry limit or omitted data")
            })?;
        let empty = page.is_empty();
        result.append(page);
        match response.get("nextCursor") {
            None | Some(Value::Null) => return Ok(result),
            Some(Value::String(next))
                if valid_id(next) && !empty && cursors.insert(next.clone()) =>
            {
                cursor = Some(json!(next));
            }
            _ => return Err(Failure::new("Codex history pagination did not advance")),
        }
    }
    Err(Failure::new("Codex history exceeded the page limit"))
}

fn completed_turn(turn: &Value) -> Result<&str> {
    if turn["status"] != "completed" {
        return Err(Failure::new("Codex history contains an incomplete turn"));
    }
    item_id(turn)
}

fn item_id(item: &Value) -> Result<&str> {
    item["id"]
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or_else(|| Failure::new("Codex history omitted a native ID"))
}

#[derive(Default)]
struct Collector {
    turns: Vec<CodexHistoryTurn>,
    turn_ids: HashSet<String>,
    item_ids: HashSet<String>,
    bytes: usize,
}

impl Collector {
    fn push(&mut self, id: &str, items: &[Value]) -> Result<()> {
        let [user, assistant] = items else {
            return Err(Failure::new(
                "Codex history turn is not one plain text exchange",
            ));
        };
        self.push_pair(id, user, assistant)
    }

    fn push_pair(&mut self, id: &str, user: &Value, assistant: &Value) -> Result<()> {
        if !self.turn_ids.insert(id.into())
            || !self.item_ids.insert(item_id(user)?.into())
            || !self.item_ids.insert(item_id(assistant)?.into())
        {
            return Err(Failure::new("Codex history repeated a native ID"));
        }
        if user["type"] != "userMessage" || assistant["type"] != "agentMessage" {
            return Err(Failure::new("Codex history has unsupported turn items"));
        }
        let [part] = entries(&user["content"], 1)? else {
            return Err(Failure::new("Codex history prompt is not one text part"));
        };
        if part["type"] != "text" {
            return Err(Failure::new("Codex history prompt is not plain text"));
        }
        let prompt = text(&part["text"])?;
        let response = text(&assistant["text"])?;
        self.bytes += prompt.len() + response.len();
        if self.bytes > TOTAL_TEXT_LIMIT {
            return Err(Failure::new("Codex history exceeded the total text limit"));
        }
        self.turns.push(CodexHistoryTurn {
            id: id.into(),
            prompt: prompt.into(),
            response: response.into(),
        });
        Ok(())
    }
}

fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty() && text.len() <= TEXT_LIMIT)
        .ok_or_else(|| Failure::new("Codex history text was empty or exceeded its limit"))
}
