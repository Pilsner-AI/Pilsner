//! Reconcile saved text and public summaries only when they extend a proven local prefix.
use super::{Connection, Event, OptionalExtension, Result, Store, Value, params, turns};
use rusqlite::TransactionBehavior;
use serde_json::json;
use std::collections::BTreeSet;

const MAX_TURNS: usize = 512;
const MAX_ROWS: usize = 4096;
const MAX_ROW_BYTES: usize = 512 * 1024;
const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedCodexTurn {
    pub id: String,
    pub prompt: String,
    pub response: String,
    /// Native item ID and the public summary before the reply.
    pub summary: Option<(String, String)>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct CodexHistoryCursor {
    agent: String,
    workspace: String,
    session: String,
    epoch: i64,
    queue_revision: i64,
    segment: i64,
    head: i64,
}

impl CodexHistoryCursor {
    pub fn session_id(&self) -> &str {
        &self.session
    }
}

impl Store {
    pub fn codex_history_cursor(&self, id: &str) -> Result<Option<CodexHistoryCursor>> {
        let tx = self.0.unchecked_transaction()?;
        let Some(cursor) = snapshot(&tx, id)? else {
            return Ok(None);
        };
        let local = active_turns(&tx, &cursor)?;
        tx.commit()?;
        Ok(local.filter(|turns| !turns.is_empty()).map(|_| cursor))
    }

    /// Append an external history suffix only if the same proven prefix is
    /// still active. The caller reads the provider history outside the store.
    pub fn reconcile_codex_history(
        &mut self,
        cursor: &CodexHistoryCursor,
        saved: &[SavedCodexTurn],
    ) -> Result<Option<Vec<Event>>> {
        if !valid_saved(saved) {
            return Ok(None);
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if snapshot(&tx, &cursor.agent)?.as_ref() != Some(cursor) {
            return Ok(None);
        }
        let Some(local) = active_turns(&tx, cursor)? else {
            return Ok(None);
        };
        if local.is_empty() || !saved.starts_with(&local) {
            return Ok(None);
        }
        let mut appended = Vec::with_capacity(4 * (saved.len() - local.len()));
        for turn in &saved[local.len()..] {
            let mut append = |kind, data| -> Result<()> {
                appended.push(turns::append(&tx, &cursor.agent, kind, &data)?);
                Ok(())
            };
            append("user_message", json!({"text":turn.prompt}))?;
            append(
                "native",
                json!({"type":"native","kind":"turn/started","payload":{
                    "method":"turn/started","params":{"threadId":cursor.session,"turn":{"id":turn.id}}
                }}),
            )?;
            if let Some((id, summary)) = &turn.summary {
                append(
                    "reasoning_delta",
                    json!({"type":"reasoning_delta","text":summary}),
                )?;
                append(
                    "native",
                    json!({"type":"native","kind":"item/completed","payload":{
                        "method":"item/completed","params":{"threadId":cursor.session,"turnId":turn.id,
                            "item":{"type":"reasoning","id":id,"summary":[summary],"content":[]}}
                    }}),
                )?;
            }
            append(
                "text_delta",
                json!({"type":"text_delta","text":turn.response}),
            )?;
            append("completed", json!({"type":"completed"}))?;
        }
        tx.commit()?;
        Ok(Some(appended))
    }
}

fn snapshot(db: &Connection, id: &str) -> Result<Option<CodexHistoryCursor>> {
    let cursor = db.prepare_cached(
        "SELECT a.workspace_id,a.session_id,a.epoch,a.queue_revision,
                coalesce((SELECT max(seq) FROM timeline WHERE agent_id=a.id
                  AND retired_by IS NULL AND kind='provider_switch'),0),
                coalesce((SELECT max(seq) FROM timeline WHERE agent_id=a.id),0)
         FROM agents a JOIN workspaces w ON w.id=a.workspace_id
         WHERE a.id=?1 AND a.provider='codex' AND a.status='idle'
           AND a.internal=0 AND a.archived=0 AND w.archived=0
           AND a.session_id IS NOT NULL AND length(CAST(a.session_id AS blob)) BETWEEN 1 AND 256
           AND NOT EXISTS(SELECT 1 FROM queue WHERE agent_id=a.id)
           AND NOT EXISTS(SELECT 1 FROM rewinds WHERE agent_id=a.id AND status IN ('pending','unknown'))",
    )?.query_row([id], |row| Ok(CodexHistoryCursor {
        agent: id.to_owned(),
        workspace: row.get(0)?,
        session: row.get(1)?,
        epoch: row.get(2)?,
        queue_revision: row.get(3)?,
        segment: row.get(4)?,
        head: row.get(5)?,
    })).optional()?;
    Ok(cursor.filter(|cursor| valid_id(&cursor.session)))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_TEXT_BYTES && !text.contains('\0')
}

fn valid_saved(saved: &[SavedCodexTurn]) -> bool {
    if saved.is_empty() || saved.len() > MAX_TURNS {
        return false;
    }
    let mut seen = BTreeSet::new();
    let mut summary_ids = BTreeSet::new();
    let mut bytes = 0;
    for turn in saved {
        if !valid_id(&turn.id)
            || !seen.insert(&turn.id)
            || !valid_text(&turn.prompt)
            || !valid_text(&turn.response)
        {
            return false;
        }
        if let Some((id, text)) = &turn.summary {
            if !valid_id(id) || !summary_ids.insert(id) || !valid_text(text) {
                return false;
            }
            bytes += id.len() + text.len();
        }
        bytes += turn.id.len() + turn.prompt.len() + turn.response.len();
        if bytes > MAX_TOTAL_BYTES {
            return false;
        }
    }
    true
}

#[derive(Default)]
struct LocalReasoning {
    started: Option<String>,
    text: String,
    before_reply: bool,
}

fn active_turns(
    db: &Connection,
    cursor: &CodexHistoryCursor,
) -> Result<Option<Vec<SavedCodexTurn>>> {
    let mut stmt = db.prepare_cached(
        "SELECT kind, CASE WHEN length(CAST(data AS blob)) <= ?4 THEN data END
         FROM timeline INDEXED BY active_timeline
         WHERE agent_id=?1 AND seq>?2 AND seq<=?3 AND retired_by IS NULL
         ORDER BY seq LIMIT ?5",
    )?;
    let mut rows = stmt.query(params![
        cursor.agent,
        cursor.segment,
        cursor.head,
        MAX_ROW_BYTES as i64,
        (MAX_ROWS + 1) as i64,
    ])?;
    let mut count = 0;
    let mut bytes = 0;
    let mut complete = Vec::new();
    let mut current: Option<SavedCodexTurn> = None;
    let mut seen = BTreeSet::new();
    let mut reasoning = LocalReasoning::default();
    while let Some(row) = rows.next()? {
        count += 1;
        let kind = row.get_ref(0)?.as_str()?;
        let Some(payload) = row.get_ref(1)?.as_str_or_null()? else {
            return Ok(None);
        };
        bytes += kind.len() + payload.len();
        if count > MAX_ROWS || bytes > MAX_TOTAL_BYTES {
            return Ok(None);
        }
        let data: Value = serde_json::from_str(payload)?;
        match kind {
            "user_message" => {
                let Some(prompt) = plain_prompt(&data) else {
                    return Ok(None);
                };
                if current.is_some() || complete.len() == MAX_TURNS {
                    return Ok(None);
                }
                current = Some(SavedCodexTurn {
                    id: String::new(),
                    prompt: prompt.to_owned(),
                    response: String::new(),
                    summary: None,
                });
                reasoning = LocalReasoning {
                    before_reply: true,
                    ..Default::default()
                };
            }
            "native" => {
                if !native(&data, cursor, current.as_mut(), &mut reasoning) {
                    return Ok(None);
                }
            }
            "text_delta" | "assistant_message" => {
                let Some(turn) = current.as_mut().filter(|turn| !turn.id.is_empty()) else {
                    return Ok(None);
                };
                let Some(text) = data["text"].as_str() else {
                    return Ok(None);
                };
                if turn.response.len() + text.len() > MAX_TEXT_BYTES {
                    return Ok(None);
                }
                turn.response.push_str(text);
            }
            "reasoning_delta" => {
                if let Some(turn) = &current {
                    let Some(text) = data["text"].as_str() else {
                        return Ok(None);
                    };
                    if reasoning.text.len() + text.len() > MAX_TEXT_BYTES {
                        return Ok(None);
                    }
                    reasoning.before_reply &=
                        !turn.id.is_empty() && turn.response.is_empty() && turn.summary.is_none();
                    reasoning.text.push_str(text);
                }
            }
            "completed" => {
                let Some(turn) = current.take() else {
                    return Ok(None);
                };
                if !valid_id(&turn.id)
                    || !seen.insert(turn.id.clone())
                    || !valid_text(&turn.response)
                    || (reasoning.started.is_some() && turn.summary.is_none())
                    || turn
                        .summary
                        .as_ref()
                        .is_some_and(|(_, text)| !reasoning.before_reply || *text != reasoning.text)
                {
                    return Ok(None);
                }
                complete.push(turn);
            }
            "session_started" if data["session_id"] == cursor.session => {}
            "usage_updated" | "rewind" => {}
            _ => return Ok(None),
        }
    }
    Ok(current.is_none().then_some(complete))
}

fn plain_prompt(data: &Value) -> Option<&str> {
    if data["steered"] == true
        || ["sender", "attachments", "images"]
            .iter()
            .any(|field| !data[field].is_null())
        || ["attachmentCount", "imageCount"]
            .iter()
            .any(|field| !data[field].is_null() && data[field].as_u64() != Some(0))
    {
        return None;
    }
    data["text"].as_str().filter(|text| valid_text(text))
}

fn native(
    data: &Value,
    cursor: &CodexHistoryCursor,
    current: Option<&mut SavedCodexTurn>,
    reasoning: &mut LocalReasoning,
) -> bool {
    let args = &data["payload"]["params"];
    match data["kind"].as_str() {
        Some("turn/started") => {
            let Some(turn) = current.filter(|turn| turn.id.is_empty()) else {
                return false;
            };
            let Some(id) = args["turn"]["id"].as_str().filter(|id| valid_id(id)) else {
                return false;
            };
            if args["threadId"] != cursor.session || !plain_items(&args["turn"]["items"], None) {
                return false;
            }
            turn.id = id.to_owned();
            true
        }
        Some("turn/completed") => current.is_some_and(|turn| {
            !turn.id.is_empty()
                && args["threadId"] == cursor.session
                && args["turn"]["id"] == turn.id
                && args["turn"]["status"] == "completed"
                && plain_items(&args["turn"]["items"], turn.summary.as_ref())
        }),
        Some(kind @ ("item/started" | "item/completed")) if args["item"]["type"] == "reasoning" => {
            let Some(turn) = current.filter(|turn| {
                !turn.id.is_empty() && turn.response.is_empty() && turn.summary.is_none()
            }) else {
                return false;
            };
            if args["threadId"] != cursor.session || args["turnId"] != turn.id {
                return false;
            }
            let item = &args["item"];
            let Some(id) = reasoning_item_id(item) else {
                return false;
            };
            if kind == "item/started" {
                if reasoning.started.is_some()
                    || !item["summary"].as_array().is_some_and(Vec::is_empty)
                {
                    return false;
                }
                reasoning.started = Some(id.to_owned());
            } else {
                let Some(summary) = reasoning_item_summary(item) else {
                    return false;
                };
                if reasoning
                    .started
                    .as_deref()
                    .is_some_and(|started| started != id)
                {
                    return false;
                }
                turn.summary = Some((id.to_owned(), summary.to_owned()));
            }
            true
        }
        Some("item/started" | "item/completed") => plain_item(&args["item"]),
        Some(kind) if kind.starts_with("item/") => matches!(
            kind,
            "item/agentMessage/delta"
                | "item/reasoning/textDelta"
                | "item/reasoning/summaryTextDelta"
                | "item/reasoning/summaryPartAdded"
        ),
        _ => true,
    }
}

fn reasoning_item_id(item: &Value) -> Option<&str> {
    if item["type"] != "reasoning"
        || !item["content"].as_array().is_some_and(Vec::is_empty)
        || !item.as_object().is_some_and(|fields| fields.len() == 4)
    {
        return None;
    }
    item["id"].as_str().filter(|id| valid_id(id))
}

fn reasoning_item_summary(item: &Value) -> Option<&str> {
    let [summary] = item["summary"].as_array()?.as_slice() else {
        return None;
    };
    summary.as_str().filter(|text| valid_text(text))
}

fn plain_items(items: &Value, summary: Option<&(String, String)>) -> bool {
    items.is_null()
        || items.as_array().is_some_and(|items| {
            let mut seen_summary = false;
            items.iter().all(|item| {
                if item["type"] != "reasoning" {
                    return plain_item(item);
                }
                let found = !seen_summary
                    && summary.is_some_and(|(id, text)| {
                        reasoning_item_id(item) == Some(id)
                            && reasoning_item_summary(item) == Some(text)
                    });
                seen_summary = true;
                found
            })
        })
}

fn plain_item(item: &Value) -> bool {
    match item["type"].as_str() {
        Some("agentMessage") => true,
        Some("userMessage") => {
            item["content"].is_null()
                || item["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .all(|part| part["type"] == "text" && part["text"].is_string())
                })
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workspace;

    const AGENT: &str = "codex-history-fixture";
    const SESSION: &str = "saved-codex-thread";

    fn fixture() -> Result<(tempfile::TempDir, Store)> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path().to_string_lossy().into_owned();
        let mut db = Store::open(&dir.path().join("history.db"))?;
        let project = db.register(&cwd, "history", false)?;
        let workspace = db.create_workspace(
            "history",
            Workspace {
                id: String::new(),
                project_id: project.id,
                name: "history".into(),
                cwd,
                kind: "directory".into(),
                archived: false,
                background: false,
            },
        )?;
        db.0.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,background,session_id)
             VALUES (?1,?2,'codex','History','idle',0,?3)",
            params![AGENT, workspace.id, SESSION],
        )?;
        Ok((dir, db))
    }

    fn turn(id: &str) -> SavedCodexTurn {
        SavedCodexTurn {
            id: id.into(),
            prompt: "Same prompt".into(),
            response: "Same answer".into(),
            summary: None,
        }
    }

    fn local_turn(db: &mut Store, id: &str) -> Result<()> {
        db.record(AGENT, "user_message", json!({"text":"Same prompt"}))?;
        db.record(
            AGENT,
            "native",
            json!({"kind":"turn/started","payload":{"params":{
                "threadId":SESSION,"turn":{"id":id}
            }}}),
        )?;
        db.record(AGENT, "text_delta", json!({"text":"Same "}))?;
        db.record(AGENT, "reasoning_delta", json!({"text":"ancillary"}))?;
        db.record(AGENT, "text_delta", json!({"text":"answer"}))?;
        db.record(AGENT, "completed", json!({}))?;
        Ok(())
    }

    #[test]
    fn appends_distinct_native_ids_even_when_the_text_is_identical() -> Result<()> {
        let (_dir, mut db) = fixture()?;
        assert!(db.codex_history_cursor(AGENT)?.is_none());
        local_turn(&mut db, "local")?;
        let cursor = db.codex_history_cursor(AGENT)?.unwrap();
        assert_eq!(cursor.session_id(), SESSION);
        let saved = [turn("local"), turn("new")];
        let appended = db.reconcile_codex_history(&cursor, &saved)?.unwrap();
        assert_eq!(
            appended
                .iter()
                .map(|event| event.kind.as_str())
                .collect::<Vec<_>>(),
            ["user_message", "native", "text_delta", "completed"]
        );
        assert_eq!(appended[1].data["payload"]["params"]["turn"]["id"], "new");
        assert_eq!(db.agent(AGENT)?.status, "idle");
        assert!(db.agent(AGENT)?.attention_reason.is_none());
        assert!(db.reconcile_codex_history(&cursor, &saved)?.is_none());

        let cursor = db.codex_history_cursor(AGENT)?.unwrap();
        assert!(
            db.reconcile_codex_history(&cursor, &saved)?
                .unwrap()
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn divergence_and_changes_since_the_cursor_never_append() -> Result<()> {
        let (_dir, mut db) = fixture()?;
        local_turn(&mut db, "local")?;
        let cursor = db.codex_history_cursor(AGENT)?.unwrap();
        let original = db.timeline_head(AGENT)?.unwrap().seq;
        let mut mismatched = turn("local");
        mismatched.response = "Different response".into();
        for saved in [
            [turn("different-id"), turn("new")],
            [mismatched, turn("new")],
            [turn("local"), turn("local")],
        ] {
            assert!(db.reconcile_codex_history(&cursor, &saved)?.is_none());
        }
        assert_eq!(db.timeline_head(AGENT)?.unwrap().seq, original);

        db.record(AGENT, "usage_updated", json!({"usage":{}}))?;
        let saved = [turn("local"), turn("new")];
        assert!(db.reconcile_codex_history(&cursor, &saved)?.is_none());
        let cursor = db.codex_history_cursor(AGENT)?.unwrap();
        db.0.execute(
            "INSERT INTO queue(agent_id,id,prompt,ordinal) VALUES (?1,'queued','pending prompt',1)",
            [AGENT],
        )?;
        assert!(db.codex_history_cursor(AGENT)?.is_none());
        assert!(db.reconcile_codex_history(&cursor, &saved)?.is_none());
        db.0.execute("DELETE FROM queue WHERE id='queued'", [])?;
        assert!(db.reconcile_codex_history(&cursor, &saved)?.is_none());
        assert_eq!(db.timeline_head(AGENT)?.unwrap().seq, original + 1);
        Ok(())
    }

    #[test]
    fn summary_must_have_one_matching_native_completion_before_reply() -> Result<()> {
        for (stream, native, summary_turn, accepts) in [
            ("Summary", "Summary", "local", true),
            ("Changed", "Summary", "local", false),
            ("Summary", "Summary", "other-turn", false),
        ] {
            let (_dir, mut db) = fixture()?;
            db.record(AGENT, "user_message", json!({"text":"Same prompt"}))?;
            db.record(
                AGENT,
                "native",
                json!({"kind":"turn/started","payload":{"params":{
                    "threadId":SESSION,"turn":{"id":"local"}
                }}}),
            )?;
            db.record(AGENT, "reasoning_delta", json!({"text":stream}))?;
            db.record(
                AGENT,
                "native",
                json!({"kind":"item/completed","payload":{"params":{
                    "threadId":SESSION,"turnId":summary_turn,
                    "item":{"type":"reasoning","id":"reason","summary":[native],"content":[]}
                }}}),
            )?;
            db.record(AGENT, "text_delta", json!({"text":"Same answer"}))?;
            db.record(AGENT, "completed", json!({}))?;
            assert_eq!(db.codex_history_cursor(AGENT)?.is_some(), accepts);
        }
        Ok(())
    }

    #[test]
    fn refuses_interrupted_or_steered_history() -> Result<()> {
        let (_dir, mut db) = fixture()?;
        local_turn(&mut db, "local")?;
        db.record(
            AGENT,
            "user_message",
            json!({"text":"a steered prompt","steered":true}),
        )?;
        assert!(db.codex_history_cursor(AGENT)?.is_none());
        let (_dir, mut db) = fixture()?;
        local_turn(&mut db, "local")?;
        db.record(AGENT, "cancelled", json!({}))?;
        assert!(db.codex_history_cursor(AGENT)?.is_none());
        Ok(())
    }
}
