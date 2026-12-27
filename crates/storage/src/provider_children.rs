//! Native Codex child history, bound to the host's managed parent identity.
use super::{Store, id};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MAX_CHILDREN: i64 = 64;
const MAX_TOOLS: i64 = 256;
const RETAINED: i64 = 512;
const MAX_PAGE: u64 = 64;
const DEFAULT_PAGE: u64 = 32;
const MAX_TEXT: usize = 4096;
const MAX_DELTA: usize = 32 * 1024;
const MAX_SEQ: i64 = 9_007_199_254_740_991;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation<'a> {
    thread_id: &'a str,
    parent_thread_id: &'a str,
    call_id: &'a str,
    #[serde(borrow)]
    update: Update<'a>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Update<'a> {
    Started,
    WorkflowStarted {
        description: &'a str,
    },
    ClaudeAgentStarted {
        name: &'a str,
        prompt: &'a str,
    },
    ClaudeBackground {
        task: &'a str,
        summary: &'a str,
        output: &'a str,
    },
    TurnStarted {
        turn_id: &'a str,
    },
    Status {
        status: Status,
    },
    TextDelta {
        text: &'a str,
    },
    Tool {
        item_id: &'a str,
        kind: Tool,
        completed: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl Status {
    fn wire(&self) -> &str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "canceled",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Tool {
    CommandExecution,
    FileChange,
    McpToolCall,
    DynamicToolCall,
    WebSearch,
}

impl Tool {
    fn label(&self) -> &str {
        match self {
            Self::CommandExecution => "Command execution",
            Self::FileChange => "File change",
            Self::McpToolCall => "MCP tool",
            Self::DynamicToolCall => "Dynamic tool",
            Self::WebSearch => "Web search",
        }
    }
}

struct Child {
    id: String,
    owner: String,
    parent: Option<String>,
    root: Vec<u8>,
    call: String,
    epoch: String,
    status: String,
    depth: i64,
    next: i64,
    created: String,
    updated: String,
    position: i64,
    provider: String,
    description: Option<String>,
}

const FIELDS: &str = "id,parent_agent_id,parent_subagent_id,root_key,call_id,epoch,status,depth,next_seq,created_at,updated_at,position,provider,description";

impl Child {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            owner: row.get(1)?,
            parent: row.get(2)?,
            root: row.get(3)?,
            call: row.get(4)?,
            epoch: row.get(5)?,
            status: row.get(6)?,
            depth: row.get(7)?,
            next: row.get(8)?,
            created: row.get(9)?,
            updated: row.get(10)?,
            position: row.get(11)?,
            provider: row.get(12)?,
            description: row.get(13)?,
        })
    }

    fn descriptor(&self) -> Value {
        let native_agent = self
            .description
            .as_deref()
            .and_then(|text| text.strip_prefix('\u{1}'));
        let (title, description, subtitle) = if let Some(name) = native_agent {
            (name.to_owned(), None, Some("Claude subagent"))
        } else if self.provider == "claude" {
            (
                "Workflow".into(),
                self.description.as_deref(),
                Some("Workflow"),
            )
        } else {
            (format!("Codex subagent {}", self.position), None, None)
        };
        json!({
            "id":self.id,"parentAgentId":self.owner,"parentSubagentId":self.parent,
            "provider":self.provider,"title":title,"description":description,"subtitle":subtitle,"status":self.status,
            "createdAt":self.created,"updatedAt":self.updated,"toolCallId":self.call,
        })
    }
}

impl Store {
    /// The caller supplies the registered parent from its live provider lane.
    /// Identifiers in an observation never select a host agent.
    pub fn observe_child(
        &mut self,
        parent_agent_id: &str,
        observation: &Value,
    ) -> Result<Vec<Value>> {
        self.observe_provider_child(parent_agent_id, "codex", observation)
    }

    pub fn observe_provider_child(
        &mut self,
        parent_agent_id: &str,
        provider: &str,
        observation: &Value,
    ) -> Result<Vec<Value>> {
        let event: Observation<'_> = Observation::deserialize(observation)
            .map_err(|_| anyhow::anyhow!("Invalid provider child observation"))?;
        ensure!(
            token(parent_agent_id)
                && token(event.thread_id)
                && token(event.parent_thread_id)
                && token(event.call_id)
                && event.thread_id != event.parent_thread_id
                && matches!(provider, "codex" | "claude"),
            "Invalid provider child identity"
        );
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let session: String = tx
            .query_row(
                "SELECT a.session_id FROM agents a JOIN workspaces w ON w.id=a.workspace_id
             WHERE a.id=?1 AND a.provider=?2 AND a.session_id IS NOT NULL
               AND a.internal=0 AND a.archived=0 AND w.archived=0",
                params![parent_agent_id, provider],
                |row| row.get(0),
            )
            .optional()?
            .context("Provider child parent is unavailable")?;
        ensure!(token(&session), "Invalid parent provider session");
        ensure!(
            !tx.prepare("SELECT 1 FROM agents WHERE provider=?1 AND session_id=?2 LIMIT 1")?
                .exists(params![provider, event.thread_id])?,
            "Provider child conflicts with a managed session"
        );
        let root = thread_key(&session);
        let (parent_child, depth) = if event.parent_thread_id == session {
            (None, 1)
        } else {
            let parent = by_thread(&tx, &thread_key(event.parent_thread_id))?
                .filter(|parent| {
                    parent.owner == parent_agent_id
                        && parent.root.as_slice() == root
                        && parent.provider == provider
                })
                .context("Provider child parent has not been observed")?;
            (Some(parent.id), parent.depth + 1)
        };
        let thread = thread_key(event.thread_id);
        let mut updates = Vec::new();
        match by_thread(&tx, &thread)? {
            Some(child) => {
                ensure!(
                    child.owner == parent_agent_id
                        && child.provider == provider
                        && child.root.as_slice() == root
                        && child.parent == parent_child
                        && child.call == event.call_id,
                    "Provider child provenance changed"
                );
                apply(&tx, &child, event.update, &mut updates)?;
            }
            None => {
                let (description, prompt) = match (provider, event.update) {
                    ("codex", Update::Started) => (None, None),
                    ("claude", Update::WorkflowStarted { description })
                        if parent_child.is_none()
                            && !description.trim().is_empty()
                            && description.len() <= 256
                            && !description.chars().any(char::is_control) =>
                    {
                        (Some(description.to_owned()), None)
                    }
                    ("claude", Update::ClaudeAgentStarted { name, prompt })
                        if token(name)
                            && !prompt.trim().is_empty()
                            && prompt.len() <= MAX_TEXT
                            && !prompt.contains('\0') =>
                    {
                        // Workflow descriptions reject control characters. Reserve this prefix
                        // for native Agent labels without changing the existing table.
                        (Some(format!("\u{1}{name}")), Some(prompt))
                    }
                    _ => anyhow::bail!("Provider child has not started"),
                };
                ensure!(depth <= 16, "Provider child nesting exceeds the limit");
                let count: i64 = tx.query_row(
                    "SELECT count(*) FROM provider_children WHERE parent_agent_id=?1",
                    [parent_agent_id],
                    |row| row.get(0),
                )?;
                ensure!(
                    count < MAX_CHILDREN,
                    "Provider child count exceeds the limit"
                );
                tx.execute(
                    "INSERT INTO provider_children(id,parent_agent_id,parent_subagent_id,thread_key,root_key,call_id,epoch,status,depth,position,provider,description)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,'running',?8,?9,?10,?11)",
                    params![id("child"), parent_agent_id, parent_child, &thread[..], &root[..], event.call_id, id("child_epoch"), depth, count+1, provider, description],
                )?;
                let child = by_thread(&tx, &thread)?.context("Provider child was not stored")?;
                updates.push(json!({"kind":"upsert","subagent":child.descriptor()}));
                if let Some(text) = prompt {
                    append_rows(
                        &tx,
                        &child,
                        vec![json!({"type":"user_message","text":text})],
                        &mut updates,
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(updates)
    }

    pub fn provider_children(&self, parent_agent_id: &str) -> Result<Vec<Value>> {
        let tx = self.0.unchecked_transaction()?;
        ensure_parent(&tx, parent_agent_id)?;
        let rows = {
            let mut stmt = tx.prepare(&format!(
                "SELECT {FIELDS} FROM provider_children WHERE parent_agent_id=?1 ORDER BY position LIMIT ?2"
            ))?;
            stmt.query_map(params![parent_agent_id, MAX_CHILDREN], Child::read)?
                .map(|row| Ok(row?.descriptor()))
                .collect::<Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(rows)
    }

    pub fn provider_child_page(
        &self,
        parent_agent_id: &str,
        subagent_id: &str,
        request: &Value,
    ) -> Result<Value> {
        let args: Page<'_> = Page::deserialize(request)
            .map_err(|_| anyhow::anyhow!("Invalid provider child timeline request"))?;
        ensure!(
            token(args.request_id)
                && token(subagent_id)
                && args
                    .parent_agent_id
                    .is_none_or(|owner| owner == parent_agent_id)
                && args.subagent_id.is_none_or(|id| id == subagent_id),
            "Invalid provider child timeline target"
        );
        if let Some(cursor) = &args.cursor {
            ensure!(
                token(cursor.epoch) && (0..=MAX_SEQ).contains(&cursor.seq),
                "Invalid provider child cursor"
            );
        }
        let tx = self.0.unchecked_transaction()?;
        ensure_parent(&tx, parent_agent_id)?;
        let child =
            by_id(&tx, parent_agent_id, subagent_id)?.context("Provider child is unavailable")?;
        let page = page(&tx, &child, args)?;
        tx.commit()?;
        Ok(page)
    }
}

fn ensure_parent(db: &Connection, owner: &str) -> Result<()> {
    ensure!(
        token(owner)
            && db
                .prepare("SELECT 1 FROM agents WHERE id=?1 AND internal=0")?
                .exists([owner])?,
        "Provider child parent is unavailable"
    );
    Ok(())
}

fn by_thread(db: &Connection, key: &[u8; 32]) -> Result<Option<Child>> {
    Ok(db
        .query_row(
            &format!("SELECT {FIELDS} FROM provider_children WHERE thread_key=?1"),
            [&key[..]],
            Child::read,
        )
        .optional()?)
}

fn by_id(db: &Connection, owner: &str, id: &str) -> Result<Option<Child>> {
    Ok(db
        .query_row(
            &format!("SELECT {FIELDS} FROM provider_children WHERE parent_agent_id=?1 AND id=?2"),
            params![owner, id],
            Child::read,
        )
        .optional()?)
}

fn token(input: &str) -> bool {
    (1..=256).contains(&input.len())
        && input
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

fn thread_key(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn tool_item(
    tx: &Transaction<'_>,
    child: &Child,
    item_id: &str,
    kind: Tool,
    completed: bool,
) -> Result<Option<Value>> {
    ensure!(token(item_id), "Invalid provider child tool identity");
    let key = thread_key(item_id);
    let previous: Option<(String, bool)> = tx
        .query_row(
            "SELECT kind,completed FROM provider_child_tools WHERE subagent_id=?1 AND item_key=?2",
            params![child.id, &key[..]],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let label = kind.label();
    if let Some((old_kind, old_done)) = previous {
        ensure!(old_kind == label, "Provider child tool kind changed");
        if old_done || !completed {
            return Ok(None);
        }
        tx.execute(
            "UPDATE provider_child_tools SET completed=1 WHERE subagent_id=?1 AND item_key=?2",
            params![child.id, &key[..]],
        )?;
    } else {
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM provider_child_tools WHERE subagent_id=?1",
            [&child.id],
            |row| row.get(0),
        )?;
        if count >= MAX_TOOLS {
            return Ok(None);
        }
        tx.execute(
            "INSERT INTO provider_child_tools(subagent_id,item_key,kind,completed) VALUES(?1,?2,?3,?4)",
            params![child.id,&key[..],label,completed],
        )?;
    }
    let mut digest = Sha256::new();
    digest.update(child.id.as_bytes());
    digest.update(key);
    let call = base16ct::lower::encode_string(&digest.finalize()[..16]);
    Ok(Some(json!({
        "type":"tool_call","callId":format!("child_tool_{call}"),"name":label,
        "detail":{"type":"plain_text","label":label},"error":null,
        "status":if completed {"completed"} else {"running"},
    })))
}

fn apply(
    tx: &Transaction<'_>,
    child: &Child,
    update: Update<'_>,
    updates: &mut Vec<Value>,
) -> Result<()> {
    match update {
        Update::TurnStarted { turn_id }
            if matches!(child.status.as_str(), "completed" | "running") =>
        {
            ensure!(token(turn_id), "Invalid child turn");
            let fresh = tx.execute(
                "INSERT INTO provider_child_turns(subagent_id,turn_key) VALUES(?1,?2)
                 ON CONFLICT(subagent_id,turn_key) DO NOTHING",
                params![child.id, &thread_key(turn_id)[..]],
            )?;
            if fresh != 0 {
                tx.execute(
                    "DELETE FROM provider_child_turns WHERE subagent_id=?1 AND ordinal <=
                     (SELECT ordinal FROM provider_child_turns WHERE subagent_id=?1
                      ORDER BY ordinal DESC LIMIT 1 OFFSET ?2)",
                    params![child.id, RETAINED],
                )?;
                if child.status == "completed" {
                    update_status(tx, child, "running", updates)?;
                }
            }
        }
        _ if child.status != "running" => {}
        Update::Started
        | Update::WorkflowStarted { .. }
        | Update::ClaudeAgentStarted { .. }
        | Update::TurnStarted { .. } => {}
        Update::Status { status } => {
            if status.wire() != child.status {
                update_status(tx, child, status.wire(), updates)?;
            }
        }
        Update::TextDelta { mut text } => {
            ensure!(
                text.len() <= MAX_DELTA,
                "Provider child delta exceeds the limit"
            );
            let mut rows = Vec::with_capacity(text.len().div_ceil(MAX_TEXT));
            while !text.is_empty() {
                let (chunk, rest) = text.split_at(text.floor_char_boundary(MAX_TEXT));
                rows.push(json!({"type":"assistant_message","text":chunk}));
                text = rest;
            }
            append_rows(tx, child, rows, updates)?;
        }
        Update::ClaudeBackground {
            task,
            summary,
            output,
        } => {
            ensure!(
                child.provider == "claude"
                    && token(task)
                    && !summary.trim().is_empty()
                    && summary.len() <= 256
                    && !summary.chars().any(char::is_control)
                    && output.len() <= MAX_TEXT
                    && !output.contains('\0'),
                "Invalid Claude background result"
            );
            append_rows(
                tx,
                child,
                vec![json!({
                    "type":"tool_call","callId":format!("claude_task_{task}"),"name":"Task notification",
                    "status":"completed","error":null,
                    "detail":{"type":"plain_text","label":summary,"text":output},
                })],
                updates,
            )?;
        }
        Update::Tool {
            item_id,
            kind,
            completed,
        } => {
            if let Some(item) = tool_item(tx, child, item_id, kind, completed)? {
                append_rows(tx, child, vec![item], updates)?;
            }
        }
    }
    Ok(())
}

fn update_status(
    tx: &Transaction<'_>,
    child: &Child,
    status: &str,
    updates: &mut Vec<Value>,
) -> Result<()> {
    tx.execute(
        "UPDATE provider_children SET status=?2,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
        params![child.id,status],
    )?;
    let child = by_id(tx, &child.owner, &child.id)?.context("Provider child disappeared")?;
    updates.push(json!({"kind":"upsert","subagent":child.descriptor()}));
    Ok(())
}

fn append_rows(
    tx: &Transaction<'_>,
    child: &Child,
    rows: Vec<Value>,
    updates: &mut Vec<Value>,
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let end = child.next + i64::try_from(rows.len())?;
    ensure!(end <= MAX_SEQ, "Provider child sequence exceeds the limit");
    let timestamp: String = tx.query_row(
        "UPDATE provider_children SET next_seq=?2,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE id=?1 RETURNING updated_at",
        params![child.id, end],
        |row| row.get(0),
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO provider_child_items(subagent_id,seq,item,timestamp) VALUES(?1,?2,?3,?4)",
    )?;
    for (seq, item) in (child.next..end).zip(rows) {
        insert.execute(params![
            child.id,
            seq,
            serde_json::to_string(&item)?,
            timestamp
        ])?;
        updates.push(json!({
            "kind":"timeline","parentAgentId":child.owner,"subagentId":child.id,
            "provider":child.provider,"item":item,"timestamp":timestamp,"seq":seq,"epoch":child.epoch,
        }));
    }
    if end > RETAINED + 1 {
        tx.execute(
            "DELETE FROM provider_child_items WHERE subagent_id=?1 AND seq<=?2",
            params![child.id, end - 1 - RETAINED],
        )?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<'a> {
    request_id: &'a str,
    parent_agent_id: Option<&'a str>,
    subagent_id: Option<&'a str>,
    direction: Option<Direction>,
    #[serde(borrow)]
    cursor: Option<Cursor<'a>>,
    limit: Option<u64>,
}

#[derive(Deserialize)]
struct Cursor<'a> {
    epoch: &'a str,
    seq: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Tail,
    Before,
    After,
}

impl Direction {
    fn wire(self) -> &'static str {
        match self {
            Self::Tail => "tail",
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

fn page(tx: &Transaction<'_>, child: &Child, args: Page<'_>) -> Result<Value> {
    let requested = args.direction.unwrap_or(if args.cursor.is_some() {
        Direction::After
    } else {
        Direction::Tail
    });
    let min: i64 = tx.query_row(
        "SELECT coalesce(min(seq),0) FROM provider_child_items WHERE subagent_id=?1",
        [&child.id],
        |row| row.get(0),
    )?;
    let max = child.next - 1;
    let stale = args
        .cursor
        .as_ref()
        .is_some_and(|cursor| cursor.epoch != child.epoch);
    let gap = !stale
        && requested == Direction::After
        && args
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.seq > max || (min > 0 && cursor.seq < min - 1));
    let reset = stale || gap;
    let direction = if reset { Direction::Tail } else { requested };
    let limit = args.limit.unwrap_or(DEFAULT_PAGE).min(MAX_PAGE) as i64;
    let cursor = args.cursor.as_ref().map(|cursor| cursor.seq);
    let (anchor, selector, order) = match direction {
        Direction::Tail => (child.next, "<", "DESC"),
        Direction::Before => (cursor.unwrap_or(child.next), "<", "DESC"),
        Direction::After => (cursor.unwrap_or(0), ">", "ASC"),
    };
    let mut stmt = tx.prepare(&format!(
        "SELECT seq,item,timestamp FROM provider_child_items WHERE subagent_id=?1 AND seq {selector} ?2 ORDER BY seq {order} LIMIT ?3"
    ))?;
    let mut rows = stmt
        .query_map(params![child.id, anchor, limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if direction != Direction::After {
        rows.reverse();
    }
    let first = rows.first().map(|row| row.0);
    let last = rows.last().map(|row| row.0);
    let has_older = min > 0 && first.is_some_and(|seq| seq > min);
    let has_newer = max > 0
        && last.map_or(direction == Direction::After && anchor < max, |seq| {
            seq < max
        });
    let cursor = |seq: Option<i64>| seq.map(|seq| json!({"epoch":child.epoch,"seq":seq}));
    let rows = rows.into_iter().map(|(seq,item,timestamp)| {
        Ok(json!({"seq":seq,"item":serde_json::from_str::<Value>(&item)?,"timestamp":timestamp}))
    }).collect::<Result<Vec<_>>>()?;
    Ok(json!({
        "requestId":args.request_id,"parentAgentId":child.owner,"subagentId":child.id,
        "provider":child.provider,"direction":requested.wire(),"epoch":child.epoch,"projection":"projected",
        "startCursor":cursor(first),"endCursor":cursor(last),"reset":reset,"staleCursor":stale,"gap":gap,
        "window":{"minSeq":min,"maxSeq":max,"nextSeq":child.next},"hasOlder":has_older,
        "hasNewer":has_newer,"rows":rows,"error":null,
    }))
}

#[cfg(test)]
#[path = "provider_children_tests.rs"]
mod tests;
