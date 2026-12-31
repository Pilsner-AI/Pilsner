//! Reconcile saved text and public summaries only when they extend a proven local prefix.
use super::{
    Agent, Connection, Context, Digest, Event, OptionalExtension, Result, Sha256, Store,
    Transaction, Value, ensure, params, receipt, records, turns,
};
use rusqlite::TransactionBehavior;
use serde_json::json;
use std::{collections::BTreeSet, path::Path};

const IMPORT_KIND: &str = "codex_import";
const OPENCODE_IMPORT_KIND: &str = "opencode_import";
const T3CODE_IMPORT_KIND: &str = "t3code_import";

fn import_kind(provider: &str) -> Result<String> {
    match provider {
        "codex" => Ok(IMPORT_KIND.into()),
        "opencode" => Ok(OPENCODE_IMPORT_KIND.into()),
        "t3code" => Ok(T3CODE_IMPORT_KIND.into()),
        "claude" | "pi" | "omp" | "acp" | "copilot" | "muse" => Ok(format!("{provider}_import")),
        _ => anyhow::bail!("unsupported native history provider"),
    }
}
const MAX_DISCOVERY_SESSIONS: usize = 200;
const MAX_TURNS: usize = 512;
const MAX_ROWS: usize = 4096;
const MAX_ROW_BYTES: usize = 512 * 1024;
const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 64 * 1024;
// Matches the native Codex reader's per-turn limit.
const MAX_SUMMARIES: usize = 6;
const MAX_SUMMARY_PARTS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedCodexTurn {
    pub id: String,
    pub prompt: String,
    pub response: String,
    /// Public summaries in native item order, each with its ID and ordered parts.
    pub summaries: Vec<(String, Vec<String>)>,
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
    /// Host-wide results have no workspace selector, so omit ambiguous roots.
    pub fn session_import_roots(&self) -> Result<Vec<(String, String)>> {
        let mut q = self.0.prepare_cached(
            "SELECT w.id, w.cwd FROM workspaces w
             WHERE w.archived=0 AND NOT EXISTS (
                 SELECT 1 FROM workspaces other
                 WHERE other.cwd=w.cwd AND other.archived=0 AND other.id<>w.id
             ) ORDER BY w.rowid DESC LIMIT 256",
        )?;
        Ok(q.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Identify already attached sessions from one native discovery window.
    pub fn attached_codex_sessions(&self, ids: &[String]) -> Result<BTreeSet<String>> {
        attached_sessions(&self.0, ids)
    }

    pub fn attached_opencode_sessions(&self, ids: &[String]) -> Result<BTreeSet<String>> {
        attached_sessions(&self.0, ids)
    }

    /// Recover the original attachment without reading provider history again.
    pub fn native_import_receipt(&self, key: &str, candidate: &Agent) -> Result<Option<Agent>> {
        let identity = import_identity(key, candidate)?;
        let tx = self.0.unchecked_transaction()?;
        let kind = import_kind(&candidate.provider)?;
        let result = saved_import(&tx, &kind, key, &identity)?;
        tx.commit()?;
        Ok(result)
    }

    /// Locate a completed import before resolving an implicit existing workspace.
    /// Callers must still confirm the original request identity and authorization.
    #[cfg(test)]
    pub fn codex_import_workspace_id(&self, key: &str) -> Result<Option<String>> {
        self.native_import_workspace_id("codex", key)
    }

    pub fn native_import_workspace_id(&self, provider: &str, key: &str) -> Result<Option<String>> {
        ensure!(valid_id(key), "invalid native import key");
        Ok(self
            .0
            .query_row(
                "SELECT a.workspace_id FROM operations o JOIN agents a ON a.id=o.resource_id
             WHERE o.kind=?1 AND o.key=?2 AND o.phase='created' AND a.internal=0",
                params![import_kind(provider)?, key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Recover a fresh workspace import without binding its provisional workspace ID.
    pub fn codex_new_workspace_import_receipt(
        &self,
        key: &str,
        candidate: &Agent,
        project_id: &str,
        cwd: &str,
    ) -> Result<Option<Agent>> {
        let identity = new_workspace_identity(key, candidate, project_id, cwd)?;
        let tx = self.0.unchecked_transaction()?;
        let kind = import_kind(&candidate.provider)?;
        let result = saved_import(&tx, &kind, key, &identity)?;
        tx.commit()?;
        Ok(result)
    }

    /// Create a new workspace record at an existing project's exact local root
    /// and attach a saved Codex session in the same transaction.
    pub fn import_codex_history_new_workspace(
        &mut self,
        key: &str,
        candidate: Agent,
        project_id: &str,
        cwd: &str,
        saved: &[SavedCodexTurn],
    ) -> Result<(Agent, bool)> {
        let identity = new_workspace_identity(key, &candidate, project_id, cwd)?;
        self.import_codex_history_at(key, candidate, saved, &identity, Some((project_id, cwd)))
    }

    /// Attach a previously read, validated native history to a new idle agent.
    /// The receipt, session attachment, and timeline commit together.
    pub fn import_native_history(
        &mut self,
        key: &str,
        candidate: Agent,
        saved: &[SavedCodexTurn],
    ) -> Result<(Agent, bool)> {
        let identity = import_identity(key, &candidate)?;
        self.import_codex_history_at(key, candidate, saved, &identity, None)
    }

    fn import_codex_history_at(
        &mut self,
        key: &str,
        candidate: Agent,
        saved: &[SavedCodexTurn],
        identity: &Value,
        new_workspace: Option<(&str, &str)>,
    ) -> Result<(Agent, bool)> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let kind = import_kind(&candidate.provider)?;
        if let Some(agent) = saved_import(&tx, &kind, key, identity)? {
            tx.commit()?;
            return Ok((agent, false));
        }

        ensure!(valid_saved(saved), "invalid or incomplete Codex history");
        if let Some((project_id, cwd)) = new_workspace {
            create_import_workspace(&tx, &candidate.workspace_id, project_id, cwd)?;
        } else {
            ensure!(
                tx.query_row(
                    "SELECT 1 FROM workspaces WHERE id=?1 AND archived=0",
                    [&candidate.workspace_id],
                    |_| Ok(()),
                )
                .optional()?
                .is_some(),
                "unknown or archived workspace"
            );
        }

        let session = candidate
            .session_id
            .as_deref()
            .expect("validated session ID");
        ensure!(
            !session_was_attached(&tx, session)?,
            "Codex session is already attached"
        );
        let title = super::normalized_title(&json!(candidate.title))?.unwrap_or_else(|| {
            let prompt = saved[0].prompt.trim();
            prompt[..prompt.floor_char_boundary(4096)].to_owned()
        });
        let (id, new) = receipt(&tx, &kind, key, identity, "agt")?;
        ensure!(new, "Codex import receipt unexpectedly exists");
        tx.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,session_id,background,labels)
             VALUES(?1,?2,?3,?4,'idle',?5,0,?6)",
            params![
                id,
                candidate.workspace_id,
                candidate.provider,
                title,
                session,
                identity["labels"].to_string()
            ],
        )?;
        if candidate.provider == "codex" {
            project_turns(&tx, &id, session, saved)?;
            let cursor = snapshot(&tx, &id)?.context("imported Codex agent is unavailable")?;
            ensure!(
                active_turns(&tx, &cursor)?.as_deref() == Some(saved),
                "Codex history cannot be reconciled after import"
            );
        } else {
            for turn in saved {
                ensure!(
                    turn.summaries.is_empty(),
                    "unsupported OpenCode history parts"
                );
                turns::append(&tx, &id, "user_message", &json!({"text":turn.prompt}))?;
                turns::append(
                    &tx,
                    &id,
                    "text_delta",
                    &json!({"type":"text_delta","text":turn.response}),
                )?;
                turns::append(&tx, &id, "completed", &json!({"type":"completed"}))?;
            }
        }
        tx.execute(
            "UPDATE operations SET phase='created' WHERE kind=?1 AND key=?2",
            params![kind, key],
        )?;
        let agent = read_import_agent(&tx, &id)?;
        tx.commit()?;
        Ok((agent, true))
    }

    pub fn codex_history_cursor(&self, id: &str) -> Result<Option<CodexHistoryCursor>> {
        let tx = self.0.unchecked_transaction()?;
        let Some(cursor) = snapshot(&tx, id)? else {
            return Ok(None);
        };
        let local = active_turns(&tx, &cursor)?;
        tx.commit()?;
        Ok(local.filter(|turns| !turns.is_empty()).map(|_| cursor))
    }

    /// Reconcile the exact completed tail and append a provider suffix only
    /// if the same proven prefix is still active.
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
        let Some(last) = local.last() else {
            return Ok(None);
        };
        let mut appended = Vec::new();
        if last.response.is_empty() {
            let Some(native) = saved.get(local.len() - 1) else {
                return Ok(None);
            };
            if !saved.starts_with(&local[..local.len() - 1])
                || native.id != last.id
                || native.prompt != last.prompt
                || native.summaries != last.summaries
            {
                return Ok(None);
            }
            // Only the wholly absent reply can be appended without claiming
            // that an ambiguous partial stream was the final answer.
            appended.push(turns::append(
                &tx,
                &cursor.agent,
                "assistant_message",
                &json!({"text":native.response,"recoveredCodexTurnId":native.id}),
            )?);
        } else if !saved.starts_with(&local) {
            return Ok(None);
        }
        appended.extend(project_turns(
            &tx,
            &cursor.agent,
            &cursor.session,
            &saved[local.len()..],
        )?);
        tx.commit()?;
        Ok(Some(appended))
    }
}

fn import_identity(key: &str, candidate: &Agent) -> Result<Value> {
    ensure!(valid_id(key), "invalid Codex import key");
    ensure!(
        import_kind(&candidate.provider).is_ok()
            && candidate.status == "idle"
            && candidate.parent_id.is_none()
            && !candidate.archived
            && !candidate.background
            && valid_id(&candidate.workspace_id)
            && candidate.session_id.as_deref().is_some_and(valid_id),
        "invalid Codex import candidate"
    );
    let labels = json!(candidate.labels);
    super::agent_labels(&labels)?;
    ensure!(
        candidate.labels.iter().all(|(name, value)| {
            valid_id(name)
                && !name.to_ascii_lowercase().starts_with("paseo.")
                && !value.chars().any(char::is_control)
        }),
        "invalid or reserved Codex import labels"
    );
    Ok(json!({
        "workspaceId":candidate.workspace_id, "provider":candidate.provider,
        "sessionId":candidate.session_id, "labels":labels,
    }))
}

fn new_workspace_identity(
    key: &str,
    candidate: &Agent,
    project_id: &str,
    cwd: &str,
) -> Result<Value> {
    ensure!(
        valid_id(project_id)
            && cwd.len() <= 8192
            && !cwd.chars().any(char::is_control)
            && Path::new(cwd).is_absolute(),
        "invalid Codex import project root"
    );
    ensure!(
        candidate.provider == "codex",
        "only Codex can import into a new workspace"
    );
    let mut identity = import_identity(key, candidate)?;
    let fields = identity
        .as_object_mut()
        .expect("Codex import identity is an object");
    fields.remove("workspaceId");
    fields.insert("placement".into(), json!("new_workspace"));
    fields.insert("projectId".into(), json!(project_id));
    fields.insert("cwd".into(), json!(cwd));
    Ok(identity)
}

fn create_import_workspace(tx: &Transaction<'_>, id: &str, project: &str, cwd: &str) -> Result<()> {
    // Match settings_project: a registered root with no workspaces is active,
    // while a project with only archived workspaces cannot be reopened here.
    let (name, kind) = tx
        .query_row(
            "SELECT p.name, CASE p.kind WHEN 'git' THEN 'local_checkout' ELSE 'directory' END
         FROM projects p WHERE p.id=?1 AND p.root=?2 AND p.kind IN ('git','directory') AND (
             NOT EXISTS(SELECT 1 FROM workspaces w WHERE w.project_id=p.id)
             OR EXISTS(SELECT 1 FROM workspaces w WHERE w.project_id=p.id AND w.archived=0)
         )",
            params![project, cwd],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
        .context("unknown or inactive Codex import project root")?;
    tx.execute(
        crate::INSERT_WORKSPACE,
        params![id, project, name, cwd, kind, false, "{}"],
    )?;
    Ok(())
}

fn saved_import(db: &Connection, kind: &str, key: &str, identity: &Value) -> Result<Option<Agent>> {
    let row = db
        .query_row(
            "SELECT digest,resource_id,phase FROM operations WHERE kind=?1 AND key=?2",
            params![kind, key],
            |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((digest, id, phase)) = row else {
        return Ok(None);
    };
    ensure!(
        Sha256::digest(serde_json::to_vec(identity)?).to_vec() == digest,
        "Codex import key already used for different input"
    );
    ensure!(phase == "created", "Codex import receipt is incomplete");
    read_import_agent(db, &id).map(Some)
}

fn read_import_agent(db: &Connection, id: &str) -> Result<Agent> {
    db.query_row(
        "SELECT * FROM agents WHERE id=?1 AND internal=0",
        [id],
        records::agent,
    )
    .context("agent for Codex import receipt not found")
}

fn session_was_attached(db: &Connection, session: &str) -> Result<bool> {
    Ok(!attached_sessions(db, &[session])?.is_empty())
}

fn attached_sessions(
    db: &Connection,
    ids: &[impl AsRef<str> + serde::Serialize],
) -> Result<BTreeSet<String>> {
    ensure!(
        ids.len() <= MAX_DISCOVERY_SESSIONS && ids.iter().all(|id| valid_id(id.as_ref())),
        "invalid Codex discovery session IDs"
    );
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    // Archived agents, pre-rewind sessions and switched providers still own
    // their history. The same statement runs inside the import write transaction.
    let mut statement = db.prepare_cached(
        "WITH wanted(id) AS MATERIALIZED (SELECT value FROM json_each(?1)),
         historic(id) AS (
             SELECT CASE kind
                 WHEN 'provider_switch' THEN json_extract(data,'$.fromSessionId')
                 WHEN 'session_started' THEN json_extract(data,'$.session_id')
             END
             FROM timeline WHERE kind IN ('provider_switch','session_started')
         )
         SELECT session_id FROM agents WHERE session_id IN (SELECT id FROM wanted)
         UNION
         SELECT original_session FROM rewinds WHERE original_session IN (SELECT id FROM wanted)
         UNION
         SELECT replacement_session FROM rewinds WHERE replacement_session IN (SELECT id FROM wanted)
         UNION
         SELECT id FROM historic WHERE id IN (SELECT id FROM wanted)",
    )?;
    Ok(statement
        .query_map([serde_json::to_string(ids)?], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn project_turns(
    tx: &Transaction<'_>,
    agent: &str,
    session: &str,
    saved: &[SavedCodexTurn],
) -> Result<Vec<Event>> {
    let mut appended = Vec::with_capacity(4 * saved.len());
    for turn in saved {
        let mut append = |kind, data| -> Result<()> {
            appended.push(turns::append(tx, agent, kind, &data)?);
            Ok(())
        };
        append("user_message", json!({"text":turn.prompt}))?;
        append(
            "native",
            json!({"type":"native","kind":"turn/started","payload":{
                "method":"turn/started","params":{"threadId":session,"turn":{"id":turn.id}}
            }}),
        )?;
        for (id, summary) in &turn.summaries {
            // Existing reasoning deltas join without inserting separators. Retain
            // Codex's individual part boundaries in the native completion below.
            append(
                "reasoning_delta",
                json!({"type":"reasoning_delta","text":summary.concat()}),
            )?;
            append(
                "native",
                json!({"type":"native","kind":"item/completed","payload":{
                    "method":"item/completed","params":{"threadId":session,"turnId":turn.id,
                        "item":{"type":"reasoning","id":id,"summary":summary,"content":[]}}
                }}),
            )?;
        }
        append(
            "text_delta",
            json!({"type":"text_delta","text":turn.response}),
        )?;
        append("completed", json!({"type":"completed"}))?;
    }
    Ok(appended)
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
            || turn.summaries.len() > MAX_SUMMARIES
        {
            return false;
        }
        for (id, parts) in &turn.summaries {
            let Some(summary_bytes) = summary_size(parts) else {
                return false;
            };
            if !valid_id(id) || !summary_ids.insert(id) {
                return false;
            }
            bytes += id.len() + summary_bytes;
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
    let mut complete: Vec<SavedCodexTurn> = Vec::new();
    let mut current: Option<SavedCodexTurn> = None;
    let mut host_turn: Option<String> = None;
    let mut started = false;
    let mut seen = BTreeSet::new();
    let mut summary_ids = BTreeSet::new();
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
        if kind != "user_message"
            && let Some(id) = data.get("turnId")
            && (id.as_str().is_none() || id.as_str() != host_turn.as_deref())
        {
            return Ok(None);
        }
        match kind {
            "user_message" => {
                let Some(prompt) = plain_prompt(&data) else {
                    return Ok(None);
                };
                if current.is_some()
                    || complete.len() == MAX_TURNS
                    || complete.last().is_some_and(|turn| turn.response.is_empty())
                {
                    return Ok(None);
                }
                host_turn = match data.get("turnId") {
                    None => None,
                    Some(Value::String(id)) if valid_id(id) => Some(id.clone()),
                    Some(_) => return Ok(None),
                };
                started = false;
                current = Some(SavedCodexTurn {
                    id: String::new(),
                    prompt: prompt.to_owned(),
                    response: String::new(),
                    summaries: Vec::new(),
                });
                reasoning = LocalReasoning {
                    before_reply: true,
                    ..Default::default()
                };
            }
            // This marker identifies the local dispatch. Only the native
            // turn/started frame below proves the provider's turn ID.
            "turn_started" => {
                if started
                    || data.get("turnId").is_none()
                    || !current.as_ref().is_some_and(|turn| turn.id.is_empty())
                {
                    return Ok(None);
                }
                started = true;
            }
            "native" => {
                if !native(&data, cursor, current.as_mut(), &mut reasoning) {
                    return Ok(None);
                }
            }
            "assistant_message" if data.get("recoveredCodexTurnId").is_some() => {
                let Some(turn) = complete.last_mut().filter(|turn| turn.response.is_empty()) else {
                    return Ok(None);
                };
                let Some(text) = data["text"].as_str().filter(|text| valid_text(text)) else {
                    return Ok(None);
                };
                if current.is_some() || data["recoveredCodexTurnId"] != turn.id {
                    return Ok(None);
                }
                turn.response = text.to_owned();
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
                reasoning.before_reply = false;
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
                    reasoning.before_reply &= !turn.id.is_empty();
                    reasoning.text.push_str(text);
                }
            }
            "completed" => {
                let Some(turn) = current.take() else {
                    return Ok(None);
                };
                if !valid_id(&turn.id)
                    || !seen.insert(turn.id.clone())
                    || (!turn.response.is_empty() && !valid_text(&turn.response))
                    || reasoning.started.is_some()
                    || ((!turn.summaries.is_empty() || turn.response.is_empty())
                        && !reasoning.text.is_empty())
                    || turn
                        .summaries
                        .iter()
                        .any(|(id, _)| !summary_ids.insert(id.clone()))
                {
                    return Ok(None);
                }
                complete.push(turn);
                host_turn = None;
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
            if args["threadId"] != cursor.session || !plain_items(&args["turn"]["items"], &[]) {
                return false;
            }
            turn.id = id.to_owned();
            true
        }
        Some("turn/completed") => current.is_some_and(|turn| {
            reasoning.before_reply = false;
            !turn.id.is_empty()
                && args["threadId"] == cursor.session
                && args["turn"]["id"] == turn.id
                && args["turn"]["status"] == "completed"
                && plain_items(&args["turn"]["items"], &turn.summaries)
        }),
        Some(kind @ ("item/started" | "item/completed")) if args["item"]["type"] == "reasoning" => {
            let Some(turn) = current.filter(|turn| {
                !turn.id.is_empty()
                    && reasoning.before_reply
                    && turn.summaries.len() < MAX_SUMMARIES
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
            if turn.summaries.iter().any(|(seen, _)| seen == id) {
                return false;
            }
            if kind == "item/started" {
                if reasoning.started.is_some()
                    || !reasoning.text.is_empty()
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
                    || !summary_matches_stream(&summary, &reasoning.text)
                {
                    return false;
                }
                // A completion supplies the boundary between deltas for different items.
                turn.summaries.push((id.to_owned(), summary));
                reasoning.started = None;
                reasoning.text.clear();
            }
            true
        }
        Some(kind @ ("item/started" | "item/completed")) => {
            let item = &args["item"];
            if kind == "item/completed" && item["type"] == "agentMessage" {
                reasoning.before_reply = false;
            }
            plain_item(item)
        }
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

fn summary_size(parts: &[impl AsRef<str>]) -> Option<usize> {
    if parts.is_empty() || parts.len() > MAX_SUMMARY_PARTS {
        return None;
    }
    let bytes = parts.iter().try_fold(0, |bytes, part| {
        let part = part.as_ref();
        valid_text(part).then_some(bytes + part.len())
    })?;
    (bytes <= MAX_TEXT_BYTES).then_some(bytes)
}

fn summary_matches_stream(parts: &[String], stream: &str) -> bool {
    parts
        .iter()
        .try_fold(stream, |rest, part| rest.strip_prefix(part.as_str()))
        == Some("")
}

fn reasoning_item_summary(item: &Value) -> Option<Vec<String>> {
    let parts = item["summary"].as_array()?;
    if parts.is_empty() || parts.len() > MAX_SUMMARY_PARTS {
        return None;
    }
    let parts = parts
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    summary_size(&parts)?;
    Some(parts.into_iter().map(str::to_owned).collect())
}

fn plain_items(items: &Value, summaries: &[(String, Vec<String>)]) -> bool {
    items.is_null()
        || items.as_array().is_some_and(|items| {
            if items.is_empty() {
                return true;
            }
            let mut expected = summaries.iter();
            let mut before_reply = true;
            items.iter().all(|item| {
                if item["type"] != "reasoning" {
                    before_reply &= item["type"] != "agentMessage";
                    return plain_item(item);
                }
                before_reply
                    && expected.next().is_some_and(|(id, parts)| {
                        reasoning_item_id(item) == Some(id)
                            && reasoning_item_summary(item).as_ref() == Some(parts)
                    })
            }) && expected.next().is_none()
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
            summaries: Vec::new(),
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
    fn reload_recovers_only_an_exact_completed_tail_without_a_reply() -> Result<()> {
        let (_dir, mut db) = fixture()?;
        db.record(
            AGENT,
            "user_message",
            json!({"text":"Same prompt","turnId":"local"}),
        )?;
        db.record(
            AGENT,
            "native",
            json!({"turnId":"local","kind":"turn/started","payload":{"params":{
                "threadId":SESSION,"turn":{"id":"native"}
            }}}),
        )?;
        db.record(AGENT, "completed", json!({"turnId":"local"}))?;
        let cursor = db
            .codex_history_cursor(AGENT)?
            .expect("completed tail can be checked");
        for different in [
            SavedCodexTurn {
                id: "other".into(),
                ..turn("native")
            },
            SavedCodexTurn {
                prompt: "another prompt".into(),
                ..turn("native")
            },
            SavedCodexTurn {
                summaries: vec![("other".into(), vec!["different summary".into()])],
                ..turn("native")
            },
        ] {
            assert!(db.reconcile_codex_history(&cursor, &[different])?.is_none());
        }
        let history = [turn("native"), turn("later")];
        assert!(db.reconcile_codex_history(&cursor, &history)?.is_some());
        assert!(db.reconcile_codex_history(&cursor, &history)?.is_none());
        let current = db
            .codex_history_cursor(AGENT)?
            .expect("repaired history remains readable");
        assert!(
            db.reconcile_codex_history(&current, &history)?
                .unwrap()
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn history_matches_native_ids_and_checks_local_turn_markers() -> Result<()> {
        for marker in ["local", "other", "duplicate", "missing-native"] {
            let (_dir, mut db) = fixture()?;
            db.record(
                AGENT,
                "user_message",
                json!({"turnId":"local","text":"Same prompt"}),
            )?;
            db.record(
                AGENT,
                "turn_started",
                json!({"turnId":if marker == "other" {"other"} else {"local"}}),
            )?;
            if marker == "duplicate" {
                db.record(AGENT, "turn_started", json!({"turnId":"local"}))?;
            }
            if marker != "missing-native" {
                db.record(
                    AGENT,
                    "native",
                    json!({"turnId":"local","kind":"turn/started","payload":{
                        "params":{"threadId":SESSION,"turn":{"id":"provider-id"}}
                    }}),
                )?;
            }
            db.record(
                AGENT,
                "text_delta",
                json!({"turnId":"local","text":"Same answer"}),
            )?;
            db.record(AGENT, "completed", json!({"turnId":"local"}))?;
            let cursor = db.codex_history_cursor(AGENT)?;
            if marker == "local" {
                let cursor = cursor.unwrap();
                assert!(
                    db.reconcile_codex_history(&cursor, &[turn("local")])?
                        .is_none()
                );
                assert!(
                    db.reconcile_codex_history(&cursor, &[turn("provider-id")])?
                        .is_some()
                );
            } else {
                assert!(cursor.is_none(), "{marker}");
            }
        }
        Ok(())
    }

    fn candidate(db: &Store, session: &str) -> Result<Agent> {
        let mut agent = db.agent(AGENT)?;
        agent.id = "ignored-candidate-id".into();
        agent.session_id = Some(session.into());
        agent.title.clear();
        agent.labels.insert("team".into(), "maps".into());
        Ok(agent)
    }

    #[test]
    fn import_receipt_recovers_the_same_agent_after_follow_up_and_rejects_changed_identity()
    -> Result<()> {
        let (_dir, mut db) = fixture()?;
        let candidate = candidate(&db, "imported-thread")?;
        assert!(db.native_import_receipt("attach", &candidate)?.is_none());

        let mut historic = turn("historic");
        historic.summaries = vec![("historic-summary".into(), vec!["Compare outcomes.".into()])];
        let initial = [historic];
        let (agent, created) = db.import_native_history("attach", candidate.clone(), &initial)?;
        assert!(created);
        assert_ne!(agent.id, candidate.id);
        assert_eq!(agent.workspace_id, candidate.workspace_id);
        assert_eq!(agent.session_id, candidate.session_id);
        assert_eq!(agent.labels, candidate.labels);
        assert_eq!(agent.title, "Same prompt");
        assert_eq!(agent.status, "idle");
        assert!(db.pending(&agent.id)?.is_empty());
        let cursor = db.codex_history_cursor(&agent.id)?.unwrap();
        assert!(
            db.reconcile_codex_history(&cursor, &initial)?
                .unwrap()
                .is_empty()
        );

        // User changes and more messages belong to the original agent.
        db.0.execute("UPDATE agents SET title='Renamed' WHERE id=?1", [&agent.id])?;
        db.record(&agent.id, "user_message", json!({"text":"Follow up"}))?;
        let head = db.timeline_head(&agent.id)?.unwrap();
        let mut retry = candidate.clone();
        retry.id = "different-candidate-id".into();
        retry.title = "Regenerated title".into();
        let receipt = db.native_import_receipt("attach", &retry)?.unwrap();
        assert_eq!(receipt.id, agent.id);
        assert_eq!(receipt.title, "Renamed");
        assert_eq!(
            db.import_native_history("attach", retry.clone(), &[])?,
            (receipt, false)
        );
        assert_eq!(db.timeline_head(&agent.id)?.unwrap().seq, head.seq);

        retry.labels.insert("team".into(), "other".into());
        assert!(db.native_import_receipt("attach", &retry).is_err());
        assert!(db.import_native_history("attach", retry, &initial).is_err());
        assert!(db.native_import_receipt("other-key", &candidate)?.is_none());
        assert!(
            db.import_native_history("other-key", candidate, &initial)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn fresh_import_recovers_the_original_workspace_across_restart_and_rejects_changed_intent()
    -> Result<()> {
        let (dir, mut db) = fixture()?;
        let cwd = dir
            .path()
            .join("registered-git")
            .to_string_lossy()
            .into_owned();
        let project = db.register(&cwd, "Registered Git", true)?;
        let mut input = candidate(&db, "fresh-workspace-thread")?;
        input.workspace_id = "ws-fresh-import-fixture".into();
        let saved = [turn("first")];
        assert!(db.codex_import_workspace_id("attach-fresh")?.is_none());
        let (agent, inserted) = db.import_codex_history_new_workspace(
            "attach-fresh",
            input.clone(),
            &project.id,
            &cwd,
            &saved,
        )?;
        assert!(inserted);
        assert_eq!(agent.workspace_id, input.workspace_id);
        let workspace = db.workspace(&agent.workspace_id)?;
        assert_eq!(workspace.cwd, cwd);
        assert_eq!(workspace.project_id, project.id);
        assert_eq!(workspace.kind, "local_checkout");
        assert!(!workspace.background && !workspace.archived);
        assert_eq!(db.legacy_timeline(&agent.id, 0, 10)?.len(), 4);

        drop(db);
        let mut db = Store::open(&dir.path().join("history.db"))?;
        let mut retry = input.clone();
        retry.workspace_id = "ws-new-provisional-id".into();
        assert_eq!(
            db.codex_import_workspace_id("attach-fresh")?,
            Some(agent.workspace_id.clone())
        );
        assert_eq!(
            db.codex_new_workspace_import_receipt("attach-fresh", &retry, &project.id, &cwd)?,
            Some(agent.clone()),
        );
        assert_eq!(
            db.import_codex_history_new_workspace(
                "attach-fresh",
                retry.clone(),
                &project.id,
                &cwd,
                &[]
            )?,
            (agent.clone(), false),
        );
        assert!(db.workspace(&retry.workspace_id).is_err());
        assert!(
            db.import_codex_history_new_workspace(
                "other-key",
                retry.clone(),
                &project.id,
                &cwd,
                &saved
            )
            .is_err()
        );
        assert!(db.workspace(&retry.workspace_id).is_err());
        assert!(db.native_import_receipt("attach-fresh", &input).is_err());
        assert!(
            db.codex_new_workspace_import_receipt(
                "attach-fresh",
                &retry,
                &project.id,
                &format!("{cwd}/.")
            )
            .is_err()
        );
        retry.labels.insert("team".into(), "changed".into());
        assert!(
            db.codex_new_workspace_import_receipt("attach-fresh", &retry, &project.id, &cwd)
                .is_err()
        );
        assert_eq!(db.legacy_timeline(&agent.id, 0, 10)?.len(), 4);
        Ok(())
    }

    #[test]
    fn fresh_import_rechecks_the_root_and_rolls_back_all_new_records() -> Result<()> {
        let (dir, mut db) = fixture()?;
        let cwd = dir.path().to_str().unwrap().to_owned();
        let mut input = candidate(&db, "fresh-rollback-thread")?;
        let workspace = db.workspace(&db.agent(AGENT)?.workspace_id)?;
        let project = workspace.project_id;
        input.workspace_id = "ws-fresh-rollback-fixture".into();
        let saved = [turn("first"), turn("second")];
        assert!(
            db.import_codex_history_new_workspace(
                "fresh-rollback",
                input.clone(),
                &project,
                &format!("{cwd}/child"),
                &saved
            )
            .is_err()
        );
        db.0.execute(
            "UPDATE workspaces SET archived=1 WHERE id=?1",
            [&workspace.id],
        )?;
        assert!(
            db.import_codex_history_new_workspace(
                "fresh-rollback",
                input.clone(),
                &project,
                &cwd,
                &saved
            )
            .is_err()
        );
        db.0.execute(
            "UPDATE workspaces SET archived=0 WHERE id=?1",
            [&workspace.id],
        )?;

        db.0.execute_batch(
            "CREATE TRIGGER fixture_reject_fresh_turn BEFORE INSERT ON timeline
          WHEN NEW.seq=5 BEGIN SELECT RAISE(ABORT, 'fixture rejects a later turn'); END;",
        )?;
        assert!(
            db.import_codex_history_new_workspace(
                "fresh-rollback",
                input.clone(),
                &project,
                &cwd,
                &saved
            )
            .is_err()
        );
        assert!(db.codex_import_workspace_id("fresh-rollback")?.is_none());
        assert!(db.workspace(&input.workspace_id).is_err());
        assert!(!session_was_attached(&db.0, "fresh-rollback-thread")?);
        assert_eq!(
            db.0.query_row("SELECT count(*) FROM timeline", [], |row| row
                .get::<_, i64>(0))?,
            0
        );

        db.0.execute_batch("DROP TRIGGER fixture_reject_fresh_turn")?;
        let (agent, fresh) =
            db.import_codex_history_new_workspace("fresh-rollback", input, &project, &cwd, &saved)?;
        assert!(fresh);
        assert_eq!(db.workspace(&agent.workspace_id)?.kind, "directory");
        assert_eq!(db.legacy_timeline(&agent.id, 0, 10)?.len(), 8);
        Ok(())
    }

    #[test]
    fn imports_refuse_archived_and_rewound_attachments_across_workspaces() -> Result<()> {
        let (_dir, mut db) = fixture()?;
        let mut request = candidate(&db, SESSION)?;
        let project = db.workspace(&request.workspace_id)?.project_id;
        let another = db.create_workspace(
            "other-workspace",
            Workspace {
                id: String::new(),
                project_id: project,
                name: "other".into(),
                cwd: db.workspace(&request.workspace_id)?.cwd,
                kind: "directory".into(),
                archived: false,
                background: false,
            },
        )?;
        request.workspace_id = another.id.clone();

        db.archive_agent(AGENT, true)?;
        assert!(
            db.import_native_history("attempt", request.clone(), &[turn("one")])
                .is_err()
        );
        db.0.execute(
            "UPDATE agents SET session_id='replacement' WHERE id=?1",
            [AGENT],
        )?;
        db.0.execute(
            "INSERT INTO rewinds(agent_id, request_key, target, head, original_session, turns_before,
                turns_removed, status, replacement_session) VALUES(?1,'rewound',1,2,?2,2,1,'confirmed','replacement')",
            params![AGENT, SESSION],
        )?;
        assert!(
            db.import_native_history("attempt", request.clone(), &[turn("one")])
                .is_err()
        );
        assert!(db.native_import_receipt("attempt", &request)?.is_none());

        request.session_id = Some("switched-thread".into());
        db.record(AGENT, "native", json!({"kind":"other"}))?;
        db.record(
            AGENT,
            "provider_switch",
            json!({"fromSessionId":"switched-thread"}),
        )?;
        assert!(
            db.import_native_history("attempt", request.clone(), &[turn("one")])
                .is_err()
        );

        db.0.execute(
            "UPDATE workspaces SET archived=1 WHERE id=?1",
            [&another.id],
        )?;
        request.session_id = Some("unclaimed-session".into());
        assert!(
            db.import_native_history("attempt", request.clone(), &[turn("one")])
                .is_err()
        );
        assert!(db.native_import_receipt("attempt", &request)?.is_none());
        Ok(())
    }

    #[test]
    fn batch_attachment_filter_includes_prior_sessions_and_excludes_unrelated_events() -> Result<()>
    {
        let (_dir, mut db) = fixture()?;
        db.record(AGENT, "session_started", json!({"session_id":"first"}))?;
        db.record(AGENT, "session_started", json!({"session_id":SESSION}))?;
        db.record(
            AGENT,
            "provider_switch",
            json!({"fromSessionId":"switched"}),
        )?;
        db.record(AGENT, "native", json!({"fromSessionId":"unrelated"}))?;
        db.0.execute(
            "UPDATE timeline SET retired_by=4 WHERE agent_id=?1 AND kind='provider_switch'",
            [AGENT],
        )?;
        db.0.execute(
            "INSERT INTO rewinds(agent_id,request_key,target,head,original_session,turns_before,
             turns_removed,status,replacement_session)
             VALUES(?1,'fixture-rewind',1,2,'rewind-original',2,1,'confirmed','rewind-replacement')",
            [AGENT],
        )?;
        db.archive_agent(AGENT, true)?;

        let ids = [
            SESSION,
            "first",
            "switched",
            "rewind-original",
            "rewind-replacement",
            "unrelated",
            "missing",
            SESSION,
        ]
        .map(str::to_owned);
        let attached = db.attached_codex_sessions(&ids)?;
        assert_eq!(
            attached,
            [
                SESSION,
                "first",
                "switched",
                "rewind-original",
                "rewind-replacement"
            ]
            .map(str::to_owned)
            .into_iter()
            .collect()
        );
        for id in &ids {
            assert_eq!(attached.contains(id), session_was_attached(&db.0, id)?);
        }
        Ok(())
    }

    #[test]
    fn batch_attachment_filter_validates_ids_before_querying() -> Result<()> {
        let (_dir, db) = fixture()?;
        assert!(db.attached_codex_sessions(&[])?.is_empty());
        assert_eq!(
            db.attached_codex_sessions(&vec![SESSION.into(); 200])?,
            BTreeSet::from([SESSION.into()])
        );
        assert!(
            db.attached_codex_sessions(&vec![SESSION.into(); 201])
                .is_err()
        );
        for value in [
            String::new(),
            " space".into(),
            "line\nfeed".into(),
            "x".repeat(257),
        ] {
            assert!(
                db.attached_codex_sessions(&[SESSION.into(), value])
                    .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn import_rolls_back_the_receipt_and_agent_when_timeline_fails() -> Result<()> {
        let (_dir, mut db) = fixture()?;
        let candidate = candidate(&db, "rollback-thread")?;
        let valid = [turn("one"), turn("two")];
        assert!(
            db.import_native_history("rollback", candidate.clone(), &[turn("one"), turn("one")])
                .is_err()
        );
        assert!(db.native_import_receipt("rollback", &candidate)?.is_none());

        db.0.execute_batch(
            "CREATE TRIGGER fixture_reject_second
          BEFORE INSERT ON timeline WHEN NEW.seq=5
          BEGIN SELECT RAISE(ABORT, 'fixture rejects a later timeline write'); END;",
        )?;
        assert!(
            db.import_native_history("rollback", candidate.clone(), &valid)
                .is_err()
        );
        assert!(db.native_import_receipt("rollback", &candidate)?.is_none());
        assert!(!session_was_attached(&db.0, "rollback-thread")?);
        assert_eq!(
            db.0.query_row("SELECT count(*) FROM timeline", [], |row| row
                .get::<_, i64>(0))?,
            0
        );

        db.0.execute_batch("DROP TRIGGER fixture_reject_second")?;
        let (agent, created) = db.import_native_history("rollback", candidate, &valid)?;
        assert!(created);
        assert_eq!(db.legacy_timeline(&agent.id, 0, 100)?.len(), 8);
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
    fn reconciles_multipart_summaries_only_on_the_exact_native_partition() -> Result<()> {
        let (_dir, mut db) = fixture()?;
        let mut local = turn("prefix");
        local.summaries = vec![
            (
                "prefix-summary".into(),
                vec![" First.\n".into(), "Second. ".into()],
            ),
            ("prefix-next".into(), vec!["Next.".into()]),
        ];
        let (agent, _) = db.import_native_history(
            "attach",
            candidate(&db, "multipart-thread")?,
            &[local.clone()],
        )?;
        let mut suffix = turn("suffix");
        suffix.summaries = vec![
            (
                "suffix-summary".into(),
                vec!["Keep ".into(), "spacing.".into()],
            ),
            ("suffix-next".into(), vec!["More".into(), " detail.".into()]),
        ];
        let saved = [local, suffix];
        let cursor = db.codex_history_cursor(&agent.id)?.unwrap();
        let original = db.timeline_head(&agent.id)?.unwrap().seq;
        for parts in [
            vec![" First.".into(), "\nSecond. ".into()],
            vec!["Second. ".into(), " First.\n".into()],
        ] {
            let mut mismatched = saved.clone();
            mismatched[0].summaries[0].1 = parts;
            assert!(db.reconcile_codex_history(&cursor, &mismatched)?.is_none());
        }
        let mut wrong_id = saved.clone();
        wrong_id[0].summaries[0].0 = "same-text-different-id".into();
        let mut wrong_order = saved.clone();
        wrong_order[0].summaries.swap(0, 1);
        let mut duplicate_id = saved.clone();
        duplicate_id[1].summaries[1].0 = "prefix-next".into();
        let mut empty_summary = saved.clone();
        empty_summary[1].summaries[1].1.clear();
        for mismatched in [wrong_id, wrong_order, duplicate_id, empty_summary] {
            assert!(db.reconcile_codex_history(&cursor, &mismatched)?.is_none());
        }
        assert_eq!(db.timeline_head(&agent.id)?.unwrap().seq, original);

        let events = db.reconcile_codex_history(&cursor, &saved)?.unwrap();
        assert_eq!(events[2].data["text"], "Keep spacing.");
        let native = &events[3].data["payload"]["params"]["item"];
        assert_eq!(native["id"], "suffix-summary");
        assert_eq!(native["summary"], json!(["Keep ", "spacing."]));
        assert_eq!(native["content"], json!([]));
        assert_eq!(events[4].data["text"], "More detail.");
        let native = &events[5].data["payload"]["params"]["item"];
        assert_eq!(native["id"], "suffix-next");
        assert_eq!(native["summary"], json!(["More", " detail."]));
        assert_eq!(native["content"], json!([]));
        assert_eq!(events[6].kind, "text_delta");
        let cursor = db.codex_history_cursor(&agent.id)?.unwrap();
        assert!(
            db.reconcile_codex_history(&cursor, &saved)?
                .unwrap()
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn local_summary_items_require_matching_streams_and_ordered_native_completions() -> Result<()> {
        let first = json!({"type":"reasoning","id":"first","summary":["First", "."],"content":[]});
        let second = json!({"type":"reasoning","id":"second","summary":["Second."],"content":[]});
        for (case, accepts) in [
            ("complete list", true),
            ("omitted list", true),
            ("empty list", true),
            ("wrong order", false),
            ("wrong start ID", false),
            ("wrong listed ID", false),
            ("wrong parts", false),
            ("partial list", false),
            ("wrong turn", false),
            ("wrong stream", false),
            ("private content", false),
            ("empty summary", false),
            ("duplicate ID", false),
            ("overlapping starts", false),
            ("uncompleted start", false),
            ("after reply", false),
            ("leftover stream", false),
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

            let item_event = |db: &mut Store, kind, turn, item: &Value| -> Result<()> {
                db.record(
                    AGENT,
                    "native",
                    json!({"kind":kind,"payload":{"params":{
                        "threadId":SESSION,"turnId":turn,"item":item
                    }}}),
                )?;
                Ok(())
            };
            let reply = |db: &mut Store| -> Result<()> {
                db.record(AGENT, "text_delta", json!({"text":"Same answer"}))?;
                Ok(())
            };
            let delta = |db: &mut Store, text| -> Result<()> {
                db.record(AGENT, "reasoning_delta", json!({"text":text}))?;
                Ok(())
            };
            let start = |db: &mut Store, id| {
                item_event(
                    db,
                    "item/started",
                    "local",
                    &json!({"type":"reasoning","id":id,"summary":[],"content":[]}),
                )
            };

            start(&mut db, "first")?;
            if case == "overlapping starts" {
                start(&mut db, "second")?;
            }
            delta(&mut db, "Fir")?;
            delta(&mut db, "st.")?;
            item_event(&mut db, "item/completed", "local", &first)?;

            if case == "after reply" {
                reply(&mut db)?;
            }
            if !matches!(case, "after reply" | "duplicate ID") {
                start(&mut db, "second")?;
            }
            delta(
                &mut db,
                if case == "wrong stream" {
                    "Different."
                } else {
                    "Second."
                },
            )?;
            let mut completion = second.clone();
            match case {
                "wrong start ID" => completion["id"] = json!("different"),
                "duplicate ID" => completion["id"] = json!("first"),
                "private content" => completion["content"] = json!(["Private."]),
                "empty summary" => completion["summary"] = json!([]),
                _ => {}
            }
            if case != "uncompleted start" {
                let turn_id = if case == "wrong turn" {
                    "other"
                } else {
                    "local"
                };
                item_event(&mut db, "item/completed", turn_id, &completion)?;
            }
            if case == "leftover stream" {
                delta(&mut db, "Unmatched.")?;
            }
            if case != "after reply" {
                reply(&mut db)?;
            }

            let mut native_turn = json!({"id":"local","status":"completed"});
            let items = match case {
                "omitted list" | "uncompleted start" => None,
                "empty list" => Some(json!([])),
                "wrong order" => Some(json!([second, first])),
                "wrong listed ID" => {
                    let mut changed = second.clone();
                    changed["id"] = json!("different");
                    Some(json!([first, changed]))
                }
                "wrong parts" => {
                    let mut changed = first.clone();
                    changed["summary"] = json!(["Fir", "st."]);
                    Some(json!([changed, second]))
                }
                "partial list" => Some(json!([first])),
                _ => Some(json!([first, second, {"type":"agentMessage"}])),
            };
            if let Some(items) = items {
                native_turn["items"] = items;
            }
            db.record(
                AGENT,
                "native",
                json!({"kind":"turn/completed","payload":{"params":{
                    "threadId":SESSION,"turn":native_turn
                }}}),
            )?;
            db.record(AGENT, "completed", json!({}))?;
            assert_eq!(db.codex_history_cursor(AGENT)?.is_some(), accepts, "{case}");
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
