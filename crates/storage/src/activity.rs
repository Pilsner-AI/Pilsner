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
const PAIRED_SCAN: usize = 4096;
const PAIRED_EVENT_BYTES: usize = 128 * 1024;
const PAIRED_JSON_BYTES: usize = 88 * 1024;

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

    /// Project the latest public updates within the caller's read snapshot.
    pub fn paired_agent_activity(&self, id: &str, limit: usize) -> Result<Value> {
        ensure!((1..=100).contains(&limit), "invalid paired activity limit");
        ensure!(!id.is_empty() && id.len() <= 128, "invalid agent ID");
        let (workspace, cwd, mode): (String, String, Option<String>) = self
            .0
            .query_row(
                "SELECT w.id,w.cwd,a.mode_id FROM agents a JOIN workspaces w ON w.id=a.workspace_id
             WHERE a.id=?1 AND NOT a.internal AND NOT a.archived AND NOT a.background
               AND NOT w.archived AND NOT w.background
               AND octet_length(w.id)<=128 AND octet_length(w.cwd)<=4096
               AND (a.mode_id IS NULL OR octet_length(a.mode_id)<=512)",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .context("agent not found")?;
        let mut stmt = self.0.prepare_cached(PAIRED_ACTIVITY)?;
        let mut rows = stmt.query(params![
            id,
            PAIRED_SCAN as i64,
            (limit + 1) as i64,
            PAIRED_EVENT_BYTES as i64
        ])?;
        let mut updates = Vec::new();
        let mut omitted = false;
        while let Some(row) = rows.next()? {
            omitted |= row.get::<_, bool>(6)?;
            let Some(seq) = row.get::<_, Option<i64>>(0)? else {
                break;
            };
            if updates.len() == limit {
                omitted = true;
                break;
            }
            let too_large = row.get::<_, bool>(5)?;
            updates.push(PairedUpdate {
                seq,
                user: row.get_ref(1)?.as_str()? == "user_message",
                text: field(row, 2)?.unwrap_or_default().to_owned(),
                turn: field(row, 3)?.map(str::to_owned),
                message: field(row, 4)?.map(str::to_owned),
                too_large,
            });
        }
        let mut result = json!({"agentId":id,"workspaceId":workspace,"cwd":cwd,
            "updateCount":updates.len(),"currentModeId":mode,"content":""});
        let available = PAIRED_JSON_BYTES.saturating_sub(serde_json::to_vec(&result)?.len());
        result["content"] = json!(paired_content(updates, omitted, available));
        ensure!(
            serde_json::to_vec(&result)?.len() <= PAIRED_JSON_BYTES,
            "paired activity is too large"
        );
        Ok(result)
    }
}

// Find candidates inside a bounded index walk before touching their JSON. A
// selected oversized record gets a placeholder and its payload is never parsed.
const PAIRED_ACTIVITY: &str = "
WITH recent AS MATERIALIZED (
    SELECT seq,kind FROM timeline INDEXED BY active_timeline
    WHERE agent_id=?1 AND retired_by IS NULL ORDER BY seq DESC LIMIT ?2
), candidates AS MATERIALIZED (
    SELECT seq,kind FROM recent WHERE kind IN ('user_message','assistant_message','text_delta')
    ORDER BY seq DESC LIMIT ?3
), projected AS MATERIALIZED (
    SELECT c.seq,c.kind,CASE WHEN octet_length(t.data)<=?4 THEN t.data END AS body
    FROM candidates c JOIN timeline t ON t.agent_id=?1 AND t.seq=c.seq
)
SELECT seq,kind,
       CASE WHEN json_type(body,'$.text')='text' THEN json_extract(body,'$.text') END,
       substr(coalesce(json_extract(body,'$.paseo.turnId'),json_extract(body,'$.turnId'),
                      json_extract(body,'$.turn_id')),1,513),
       substr(coalesce(json_extract(body,'$.messageId'),json_extract(body,'$.message_id')),1,513),
       body IS NULL, (SELECT count(*) FROM recent)=?2
FROM (SELECT 1) LEFT JOIN projected ON true ORDER BY seq DESC";

struct PairedUpdate {
    seq: i64,
    user: bool,
    text: String,
    turn: Option<String>,
    message: Option<String>,
    too_large: bool,
}

fn paired_content(updates: Vec<PairedUpdate>, omitted: bool, available: usize) -> String {
    const LARGE: &str = "[Activity update omitted: too large.]";
    const CLIPPED: &str = "[Earlier text omitted.] ";
    const HEADER_RESERVE: usize = 256;
    let count = updates.len();
    let mut entries: Vec<PairedUpdate> = Vec::new();
    for update in updates.into_iter().rev() {
        if let Some(last) = entries.last_mut()
            && !last.user
            && !update.user
            && !last.too_large
            && !update.too_large
            && last.seq.checked_add(1) == Some(update.seq)
            && last.turn == update.turn
            && last.message == update.message
            && update.turn.as_ref().is_none_or(|s| s.len() <= MAX_KEY)
            && update.message.as_ref().is_none_or(|s| s.len() <= MAX_KEY)
        {
            last.text.push_str(&update.text);
            last.seq = update.seq;
        } else {
            entries.push(update);
        }
    }
    let mut budget = available.saturating_sub(HEADER_RESERVE);
    let mut lines = Vec::new();
    let mut clipped = false;
    for entry in entries.iter().rev() {
        let text = if entry.too_large {
            LARGE
        } else {
            entry.text.trim_matches(js_space)
        };
        if text.is_empty() {
            continue;
        }
        let role = if entry.user && !entry.too_large {
            "[User] "
        } else {
            ""
        };
        let cost = text.chars().map(json_char_len).sum::<usize>() + role.len() + 2;
        if cost <= budget {
            lines.push(format!("{role}{text}"));
            budget -= cost;
            continue;
        }
        clipped = true;
        if let Some(mut rest) = budget.checked_sub(CLIPPED.len() + role.len() + 2) {
            let mut start = text.len();
            for (index, ch) in text.char_indices().rev() {
                let Some(left) = rest.checked_sub(json_char_len(ch)) else {
                    break;
                };
                start = index;
                rest = left;
            }
            if start < text.len() {
                lines.push(format!("{role}{CLIPPED}{}", &text[start..]));
            }
        }
        break;
    }
    let mut content = format!("Showing {count} public updates.");
    if omitted {
        content.push_str(" Older activity may be omitted by the read limit.");
    }
    if clipped {
        content.push_str(" Activity was truncated to fit the response limit.");
    }
    content.push_str("\n\n");
    if lines.is_empty() {
        content.push_str("No activity to display.");
    }
    for (index, line) in lines.iter().rev().enumerate() {
        if index > 0 {
            content.push('\n');
        }
        content.push_str(line);
    }
    content
}

fn json_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => 2,
        '\u{0}'..='\u{1f}' => 6,
        _ => ch.len_utf8(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<(tempfile::TempDir, Store)> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(&temp.path().join("activity.db"))?;
        store.0.execute_batch(
            "INSERT INTO projects(id,name,root,kind) VALUES ('p','Project','/fixture','directory');
             INSERT INTO workspaces(id,project_id,name,cwd,kind,archived,background) VALUES
                ('main','p','Main','/fixture/main','directory',0,0),
                ('hidden','p','Hidden','/fixture/hidden','directory',0,1),
                ('past','p','Past','/fixture/past','directory',1,0);
             INSERT INTO agents(id,workspace_id,provider,title,status,archived,internal,background,mode_id) VALUES
                ('visible','main','codex','Visible','idle',0,0,0,'fixture-mode'),
                ('archived','main','codex','Archived','idle',1,0,0,NULL),
                ('internal','main','codex','Internal','idle',0,1,0,NULL),
                ('background','main','codex','Background','idle',0,0,1,NULL),
                ('hidden-ws','hidden','codex','Hidden workspace','idle',0,0,0,NULL),
                ('past-ws','past','codex','Retired workspace','idle',0,0,0,NULL);",
        )?;
        Ok((temp, store))
    }

    #[test]
    fn paired_activity_has_exact_scope_and_only_returns_public_text() -> Result<()> {
        let (temp, store) = fixture()?;
        let events = [
            (
                "user_message",
                json!({"text":"First prompt","sender":"secret-sender","attachments":[{"path":"private-path"}]}),
            ),
            (
                "assistant_message",
                json!({"text":"Caf\u{e9}","turnId":"private-turn","messageId":"private-message"}),
            ),
            (
                "text_delta",
                json!({"text":" reply.","turnId":"private-turn","messageId":"private-message"}),
            ),
            (
                "text_delta",
                json!({"text":"Separate turn.","turnId":"another-turn","messageId":"private-message"}),
            ),
            ("reasoning", json!({"text":"private-reasoning"})),
            (
                "tool_call",
                json!({"name":"private-tool","arguments":{"token":"private-token"}}),
            ),
            ("permission", json!({"text":"private-permission"})),
            ("failed", json!({"message":"private-error"})),
            ("text_delta", json!({"text":"private-retired"})),
            ("user_message", json!({"text":"Second prompt"})),
        ];
        for (index, (kind, data)) in events.into_iter().enumerate() {
            store.0.execute(
                "INSERT INTO timeline(agent_id,seq,kind,data,retired_by) VALUES ('visible',?1,?2,?3,?4)",
                params![index as i64 + 1, kind, data.to_string(), (index == 8).then_some(11)],
            )?;
        }
        let path = temp.path().join("activity.db");
        let result = Store::read_snapshot(&path, |db| db.paired_agent_activity("visible", 100))?;
        assert_eq!(result["updateCount"], 5);
        assert_eq!(result["currentModeId"], "fixture-mode");
        assert_eq!(result["workspaceId"], "main");
        assert_eq!(result["cwd"], "/fixture/main");
        assert_eq!(
            result["content"],
            "Showing 5 public updates.\n\n[User] First prompt\nCaf\u{e9} reply.\nSeparate turn.\n[User] Second prompt"
        );
        let latest = store.paired_agent_activity("visible", 2)?;
        assert_eq!(latest["updateCount"], 2);
        assert!(
            latest["content"]
                .as_str()
                .unwrap()
                .contains("Older activity")
        );
        assert!(
            latest["content"]
                .as_str()
                .unwrap()
                .ends_with("Separate turn.\n[User] Second prompt")
        );
        for id in [
            "vis",
            " visible ",
            "archived",
            "internal",
            "background",
            "hidden-ws",
            "past-ws",
        ] {
            assert!(store.paired_agent_activity(id, 10).is_err(), "{id}");
        }
        for limit in [0, 101] {
            assert!(store.paired_agent_activity("visible", limit).is_err());
        }
        Ok(())
    }

    #[test]
    fn paired_activity_bounds_sql_scan_and_escaped_utf8_response() -> Result<()> {
        let (_temp, store) = fixture()?;
        let unicode = "\u{1f469}\u{200d}\u{1f4bb}\"\\\u{1}".repeat(3000);
        let large = json!({"text":format!("removed prefix {unicode} retained suffix")}).to_string();
        store.0.execute(
            "INSERT INTO timeline(agent_id,seq,kind,data) VALUES ('visible',1,'text_delta',?1),
               ('visible',2,'text_delta',?1), ('visible',3,'user_message',?2)",
            params![
                large,
                json!({"text":"x".repeat(PAIRED_EVENT_BYTES)}).to_string()
            ],
        )?;
        let result = store.paired_agent_activity("visible", 100)?;
        let content = result["content"].as_str().unwrap();
        assert_eq!(result["updateCount"], 3);
        assert!(serde_json::to_vec(&result)?.len() <= PAIRED_JSON_BYTES);
        assert!(content.contains("Activity was truncated"));
        assert!(content.contains("[Earlier text omitted.]"));
        assert!(content.contains("retained suffix"));
        assert!(content.contains("[Activity update omitted: too large.]"));
        assert!(content.contains("\u{1f469}\u{200d}\u{1f4bb}"));
        store.0.execute(
            "WITH RECURSIVE ids(seq) AS (SELECT 4 UNION ALL SELECT seq+1 FROM ids WHERE seq<?1)
             INSERT INTO timeline(agent_id,seq,kind,data)
             SELECT 'visible',seq,'reasoning','{}' FROM ids",
            [PAIRED_SCAN as i64 + 3],
        )?;
        let result = store.paired_agent_activity("visible", 100)?;
        assert_eq!(result["updateCount"], 0);
        assert!(
            result["content"]
                .as_str()
                .unwrap()
                .contains("Older activity")
        );
        assert!(
            result["content"]
                .as_str()
                .unwrap()
                .ends_with("No activity to display.")
        );
        Ok(())
    }
}
