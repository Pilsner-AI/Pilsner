//! A bounded curator for the active timeline, compatible with the Paseo activity output.
use super::handoff::js_space;
use super::{Context, OptionalExtension, Result, Store, ensure, params};
use rusqlite::{Row, types::ValueRef};
use serde_json::{Value, json};
use std::{collections::HashMap, fmt::Write as _};

const MAX_UPDATES: usize = 100_000;
const MAX_TEXT: usize = 64 * 1024;
const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_KEY: usize = 512;

impl Store {
    /// The MCP tools take IDs and prefixes, while other lookup paths can also take titles.
    pub fn resolve_tool_agent(&self, identifier: &str, workspace: Option<&str>) -> Result<String> {
        let query = identifier.trim_matches(js_space);
        ensure!(
            !query.is_empty() && query.len() <= 256 && !query.chars().any(char::is_control),
            "invalid agent ID"
        );
        if let Some(id) = self.0.query_row(
            "SELECT id FROM agents WHERE id=?1 AND internal=0 AND (?2 IS NULL OR workspace_id=?2)",
            params![query, workspace],
            |row| row.get(0),
        ).optional()? {
            return Ok(id);
        }
        let lower = query.to_ascii_lowercase();
        let mut stmt = self.0.prepare_cached(
            "SELECT id FROM agents
             WHERE internal=0 AND (?2 IS NULL OR workspace_id=?2)
               AND instr(lower(id),?1)=1
             ORDER BY id LIMIT 2",
        )?;
        let mut rows = stmt.query(params![lower, workspace])?;
        let id = rows.next()?.map(|row| row.get(0)).transpose()?;
        ensure!(
            rows.next()?.is_none(),
            "Agent ID prefix is ambiguous. Pass a longer prefix or the full agent ID."
        );
        id.with_context(|| format!("Agent not found: {query}"))
    }

    /// Read mode and active events in one SQLite snapshot, without a provider launch.
    pub fn agent_activity(&self, id: &str, limit: Option<f64>) -> Result<Value> {
        let tx = self
            .0
            .is_autocommit()
            .then(|| self.0.unchecked_transaction())
            .transpose()?;
        let mode: Option<String> = self
            .0
            .query_row(
                "SELECT mode_id FROM agents WHERE id=?1 AND internal=0",
                [id],
                |row| row.get(0),
            )
            .context("Agent not found")?;
        let result = {
            let mut stmt = self.0.prepare_cached(ACTIVITY)?;
            let mut rows = stmt.query(params![id, MAX_UPDATES as i64 + 1, MAX_TEXT as i64 + 1])?;
            let mut activity = Activity::default();
            while let Some(row) = rows.next()? {
                activity.append(row)?;
            }
            activity.finish(id, mode, limit)?
        };
        if let Some(tx) = tx {
            tx.commit()?;
        }
        Ok(result)
    }
}

// Keep opaque native events, attachments, tool arguments, environment and results out of
// the curator. Only bounded fields from the normalized timeline are selected.
const ACTIVITY: &str = "
SELECT kind,
 CASE
   WHEN kind IN ('user_message','assistant_message','text_delta','reasoning','reasoning_delta')
     AND json_type(data,'$.text')='text'
     THEN substr(json_extract(data,'$.text'),1,?3)
   WHEN kind='failed' THEN 'Agent failed'
   WHEN kind IN ('error','interrupted','steer_uncertain','turn_failed')
     AND json_type(data,'$.message')='text'
     THEN substr(json_extract(data,'$.message'),1,?3)
   WHEN kind='tool_call' THEN substr(json_extract(data,'$.name'),1,128)
   WHEN kind='compaction' THEN substr(json_extract(data,'$.status'),1,16)
   WHEN kind='provider_switch' THEN substr(json_extract(data,'$.fromProvider'),1,96)
   WHEN kind='todo' AND length(json_extract(data,'$.items'))<=?3
     THEN json_extract(data,'$.items')
 END,
 CASE WHEN kind IN ('assistant_message','text_delta','reasoning','reasoning_delta','tool_call')
   THEN substr(coalesce(json_extract(data,'$.paseo.turnId'),json_extract(data,'$.turnId'),
     json_extract(data,'$.turn_id')),1,513)
 END,
 CASE WHEN kind IN ('assistant_message','text_delta')
   THEN substr(coalesce(json_extract(data,'$.messageId'),json_extract(data,'$.message_id')),1,513)
 WHEN kind='tool_call'
   THEN substr(coalesce(json_extract(data,'$.callId'),json_extract(data,'$.toolCallId')),1,513)
 WHEN kind='plugin' THEN substr(json_extract(data,'$.id'),1,513)
 END,
 CASE WHEN kind='provider_switch' THEN substr(json_extract(data,'$.toProvider'),1,96)
      WHEN kind='plugin' THEN substr(json_extract(data,'$.pluginId'),1,513) END
FROM timeline INDEXED BY active_timeline
WHERE agent_id=?1 AND retired_by IS NULL AND kind IN
 ('user_message','assistant_message','text_delta','reasoning','reasoning_delta','tool_call',
  'error','failed','interrupted','steer_uncertain','turn_failed','compaction','provider_switch',
  'todo','plugin','notification')
ORDER BY seq LIMIT ?2";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    User,
    Assistant,
    Thought,
    Tool,
    Error,
    Compact,
    Switch,
    Tasks,
    Hidden,
}

impl Kind {
    fn parse(kind: &str) -> Self {
        match kind {
            "user_message" => Self::User,
            "assistant_message" | "text_delta" => Self::Assistant,
            "reasoning" | "reasoning_delta" => Self::Thought,
            "tool_call" => Self::Tool,
            "error" | "failed" | "interrupted" | "steer_uncertain" | "turn_failed" => Self::Error,
            "compaction" => Self::Compact,
            "provider_switch" => Self::Switch,
            "todo" => Self::Tasks,
            _ => Self::Hidden,
        }
    }
}

struct Entry {
    start: usize,
    end: usize,
    kind: Kind,
    text: String,
    extra: String,
    turn: Option<String>,
    message: Option<String>,
}

#[derive(Default)]
struct Activity {
    updates: usize,
    input: usize,
    entries: Vec<Entry>,
    tools: HashMap<String, usize>,
    plugins: HashMap<(String, String), usize>,
    last_non_user: Option<usize>,
    through: usize,
}

impl Activity {
    fn append(&mut self, row: &Row<'_>) -> Result<()> {
        self.updates += 1;
        ensure!(
            self.updates <= MAX_UPDATES,
            "Agent activity exceeds the update limit."
        );
        let raw = row.get_ref(0)?.as_str()?;
        let kind = Kind::parse(raw);
        let text = field(row, 1)?.unwrap_or_default();
        let turn = field(row, 2)?.filter(|s| s.len() <= MAX_KEY);
        let key = field(row, 3)?.filter(|s| s.len() <= MAX_KEY);
        let extra = field(row, 4)?.unwrap_or_default();
        self.input += text.len() + turn.map_or(0, str::len) + key.map_or(0, str::len) + extra.len();
        ensure!(
            self.input <= MAX_INPUT,
            "Agent activity exceeds the input text limit."
        );
        let seq = self.updates;
        if kind == Kind::Switch {
            self.tools.clear();
        }
        if let (Kind::Tool, Some(key)) = (kind, key) {
            if let Some(index) = self.tools.get(key).copied()
                && self.entries[index].turn.as_deref() == turn
            {
                let entry = &mut self.entries[index];
                entry.end = seq;
                if !text.is_empty() {
                    entry.text = text.into();
                }
                if self.last_non_user == Some(index) {
                    self.through = seq;
                }
                return Ok(());
            }
            self.tools.insert(key.into(), self.entries.len());
        }
        if raw == "plugin"
            && extra.len() <= MAX_KEY
            && let Some(key) = key
        {
            let identity = (extra.to_owned(), key.to_owned());
            if let Some(index) = self.plugins.get(&identity).copied() {
                self.entries[index].end = seq;
                return Ok(());
            }
            self.plugins.insert(identity, self.entries.len());
        }
        if matches!(kind, Kind::Assistant | Kind::Thought)
            && let Some(index) = self.last_non_user
        {
            let adjacent = index + 1 == self.entries.len();
            let existing = &mut self.entries[index];
            let continues = match kind {
                Kind::Assistant => {
                    (adjacent || key.is_some())
                        && key.is_none_or(|key| existing.message.as_deref() == Some(key))
                }
                Kind::Thought => adjacent,
                _ => false,
            };
            if continues
                && self.through + 1 == seq
                && existing.kind == kind
                && existing.turn.as_deref() == turn
            {
                existing.end = seq;
                push_piece(&mut existing.text, text);
                self.through = seq;
                return Ok(());
            }
        }
        if kind != Kind::User {
            self.last_non_user = Some(self.entries.len());
        }
        self.through = seq;
        self.entries.push(Entry {
            start: seq,
            end: seq,
            kind,
            turn: turn.map(str::to_owned),
            message: key.filter(|_| kind == Kind::Assistant).map(str::to_owned),
            text: text.into(),
            extra: extra.into(),
        });
        Ok(())
    }

    fn finish(self, id: &str, mode: Option<String>, limit: Option<f64>) -> Result<Value> {
        let total = self.entries.len();
        let requested = limit.unwrap_or_default();
        ensure!(requested.is_finite(), "invalid activity limit");
        let limit = requested.floor().max(0.0) as usize;
        let mut start = if limit == 0 {
            0
        } else {
            total.saturating_sub(limit)
        };
        // A tool update can straddle the cutoff. Include all entries in that source span.
        for (index, entry) in self.entries[..start].iter().enumerate().rev() {
            if entry.end >= self.entries[start].start {
                start = index;
            }
        }
        let noun = if total == 1 { "activity" } else { "activities" };
        let shown = total - start;
        let header = if shown < total {
            format!("Showing {shown} of {total} {noun} (limited to {requested})")
        } else {
            format!("Showing all {total} {noun}")
        };
        let mut content = String::new();
        for entry in &self.entries[start..] {
            let text = entry.render()?;
            if text.is_empty() {
                continue;
            }
            ensure!(
                content.len() + text.len() < MAX_TEXT,
                "Agent activity exceeds the output text limit; request fewer activities."
            );
            if !content.is_empty() {
                content.push('\n');
            }
            content.push_str(&text);
        }
        if content.is_empty() {
            content.push_str("No activity to display.");
        }
        Ok(
            json!({"agentId":id,"updateCount":self.updates,"currentModeId":mode,
                  "content":format!("{header}\n\n{content}")}),
        )
    }
}

impl Entry {
    fn render(&self) -> Result<String> {
        let trimmed = self.text.trim_matches(js_space);
        Ok(match self.kind {
            Kind::User => format!("[User] {trimmed}"),
            Kind::Assistant => trimmed.to_owned(),
            Kind::Thought if !trimmed.is_empty() => format!("[Thought] {trimmed}"),
            Kind::Error => format!("[Error] {}", self.text),
            Kind::Compact if trimmed == "completed" => "[Compacted]".into(),
            Kind::Switch => {
                let from = safe_provider(&self.text);
                let to = safe_provider(&self.extra);
                format!("[Switched provider: {from} -> {to}]")
            }
            Kind::Tool => match trimmed {
                "read" | "Read" | "read_file" => "[Read]",
                "write" | "Write" | "write_file" | "edit" | "Edit" | "edit_file"
                | "apply_patch" => "[Edit]",
                "bash" | "Bash" | "shell" | "run_command" | "exec_command" => "[Shell]",
                "search" | "Grep" | "grep" | "rg" => "[Search]",
                "heartbeat" => "[Heartbeat]",
                _ => "[Tool]",
            }
            .into(),
            Kind::Tasks => {
                let mut output = "[Tasks]".to_owned();
                if let Ok(items) = serde_json::from_str::<Vec<Value>>(&self.text) {
                    for item in items.iter().take(256) {
                        if let Some(text) = item["text"].as_str() {
                            let checkbox = if item["completed"] == true { 'x' } else { ' ' };
                            write!(output, "\n- [{checkbox}] {text}")?;
                        }
                    }
                }
                output
            }
            _ => String::new(),
        })
    }
}

fn push_piece(out: &mut String, text: &str) {
    // Preserve the overflow for finish() to report if this entry is selected.
    let cap = (MAX_TEXT + 4).saturating_sub(out.len());
    out.push_str(&text[..text.floor_char_boundary(cap.min(text.len()))]);
}

fn safe_provider(value: &str) -> &str {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        value
    } else {
        "unknown"
    }
}

fn field<'a>(row: &'a Row<'_>, index: usize) -> Result<Option<&'a str>> {
    Ok(match row.get_ref(index)? {
        ValueRef::Text(value) => Some(std::str::from_utf8(value)?),
        _ => None,
    })
}
