//! Curated timeline checkpoints using the Paseo fork context format.
use super::Store;
use super::handoff::{js_space, push_prefix as prefix};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Row, params, types::ValueRef};
use serde_json::{Value, json};

const MAX_ROWS: usize = 4096;
const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_OUTPUT: usize = 100_000;
const MAX_METADATA: usize = 1000;
const OMITTED: &str = "[Earlier chat history omitted]\n";
const PARTIAL: &str = "\n[Message truncated]\n";
const CLOSE: &str = "\n</chat-history-summary>";
const CURSOR_ERROR: &str = "Selected timeline position is no longer available.";
const MESSAGE_ERROR: &str = "Selected assistant message is no longer available.";

impl Store {
    /// Use a separate reader so a long history does not block the host writer.
    pub fn read_fork_context(
        path: &std::path::Path,
        agent: &str,
        request: &Value,
    ) -> Result<Value> {
        Self::read_fork_context_for(path, agent, request, true)
    }

    pub fn read_fork_context_for(
        path: &std::path::Path,
        agent: &str,
        request: &Value,
        rewind: bool,
    ) -> Result<Value> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        Self(conn).fork_context_for(agent, request, rewind)
    }

    /// Build chat history from a consistent view of the visible, non-retired timeline.
    pub fn fork_context(&self, agent: &str, request: &Value) -> Result<Value> {
        self.fork_context_for(agent, request, true)
    }

    fn fork_context_for(&self, agent: &str, request: &Value, rewind: bool) -> Result<Value> {
        ensure!(request.is_object(), "Invalid fork context request.");
        let cursor = request
            .get("boundaryCursor")
            .map(parse_cursor)
            .transpose()?;
        let message = request
            .get("boundaryMessageId")
            .map(|v| v.as_str().filter(|s| s.len() <= 512).context(MESSAGE_ERROR))
            .transpose()?
            .map(|s| s.trim_matches(js_space))
            .filter(|s| !s.is_empty());

        let tx = self.0.unchecked_transaction()?;
        let (title, cwd, epoch): (String, String, i64) = tx
            .query_row(
                "SELECT a.title,w.cwd,a.epoch FROM agents a JOIN workspaces w ON w.id=a.workspace_id
                 WHERE a.id=?1 AND a.internal=0",
                [agent],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .context("Source agent not found.")?;
        if let Some((supplied, _)) = cursor {
            let mut current = format!("ep-{agent}-{epoch}");
            if !rewind {
                current.push_str(&super::retirement_suffix(
                    super::rewind::retirement_count_in(&tx, agent, None)?,
                ));
            }
            ensure!(supplied == current, CURSOR_ERROR);
        }
        let prompt = if cursor.is_none() {
            message
                .and_then(|s| s.strip_prefix("prompt:"))
                .map(|s| {
                    let seq = s
                        .parse::<i64>()
                        .ok()
                        .filter(|seq| *seq > 0)
                        .context("Selected prompt is no longer available.")?;
                    ensure!(
                        seq.to_string() == s,
                        "Selected prompt is no longer available."
                    );
                    Ok::<_, anyhow::Error>(seq)
                })
                .transpose()?
        } else {
            None
        };
        let assistant = match (cursor, prompt, message) {
            (None, None, Some(id)) => Some(assistant_boundary(&tx, agent, id)?),
            _ => None,
        };
        let upper = cursor
            .map(|(_, seq)| seq)
            .or(prompt)
            .or(assistant)
            .unwrap_or(i64::MAX);
        let upper_peek = if cursor.is_some() {
            upper.saturating_add(1)
        } else {
            upper
        };
        let mut projected = Vec::<Projected>::new();
        {
            // The peek only checks whether a cursor is in the middle of a projected row.
            // The selected columns never transfer arbitrary provider data into the curator.
            let mut stmt = tx.prepare_cached(
                "SELECT seq,kind,
                   CASE WHEN seq<=?2 AND kind IN ('user_message','assistant_message','text_delta')
                        THEN json_extract(data,'$.text') END,
                   CASE WHEN kind IN ('assistant_message','text_delta')
                        THEN coalesce(json_extract(data,'$.messageId'),json_extract(data,'$.message_id')) END,
                   CASE WHEN kind IN ('assistant_message','text_delta')
                        THEN coalesce(json_extract(data,'$.turnId'),json_extract(data,'$.turn_id')) END,
                   CASE WHEN kind='user_message' THEN json_type(data,'$.steered') IS 'true' ELSE 0 END,
                   CASE WHEN seq<=?2 AND kind='tool_call' THEN json_extract(data,'$.name') END
                 FROM timeline WHERE agent_id=?1 AND retired_by IS NULL AND seq<=?3
                 ORDER BY seq LIMIT ?4",
            )?;
            let mut rows = stmt.query(params![agent, upper, upper_peek, MAX_ROWS as i64 + 2])?;
            let mut read = 0;
            let mut bytes = 0;
            while let Some(row) = rows.next()? {
                let seq: i64 = row.get(0)?;
                if seq <= upper {
                    read += 1;
                    ensure!(read <= MAX_ROWS, "Fork history exceeds the row limit.");
                }
                let Some(kind) = Kind::parse(row.get_ref(1)?.as_str()?) else {
                    continue;
                };
                let message = field(row, 3)?.filter(|id| id.len() <= 512);
                let turn = field(row, 4)?.filter(|id| id.len() <= 512);
                let text = field(row, 2)?;
                let previous = projected.last_mut().filter(|previous| {
                    matches!(kind, Kind::Assistant | Kind::Reasoning)
                        && previous.kind == kind
                        && previous.end.checked_add(1) == Some(seq)
                        && previous.message.as_deref() == message
                        && previous.turn.as_deref() == turn
                });
                if seq > upper {
                    ensure!(previous.is_none(), CURSOR_ERROR);
                    break;
                }
                bytes += text.map_or(0, str::len);
                ensure!(bytes <= MAX_INPUT, "Fork history exceeds the text limit.");
                if let Some(previous) = previous {
                    previous.end = seq;
                    previous.text.push_str(text.unwrap_or_default());
                } else {
                    projected.push(Projected {
                        kind,
                        end: seq,
                        text: text.unwrap_or_default().to_owned(),
                        message: message.map(str::to_owned),
                        turn: turn.map(str::to_owned),
                        prompt: kind == Kind::User && !row.get::<_, bool>(5)?,
                        tool: kind.tool_label(field(row, 6)?),
                    });
                }
            }
        }
        let boundary_index = if let Some((_, seq)) = cursor {
            projected
                .iter()
                .position(|p| p.end == seq)
                .context(CURSOR_ERROR)?
        } else if let Some(seq) = prompt {
            projected
                .iter()
                .position(|p| p.prompt && p.end == seq)
                .context("Selected prompt is no longer available.")?
        } else if let Some(seq) = assistant {
            projected
                .iter()
                .position(|p| p.kind == Kind::Assistant && p.end == seq)
                .context(MESSAGE_ERROR)?
        } else {
            projected.len().saturating_sub(1)
        };
        projected.truncate(boundary_index + 1);
        let text = render(&projected, &title, &cwd);
        tx.commit()?;
        Ok(json!({
            "attachment":{"type":"text","mimeType":"text/plain","contextKind":"chat_history","title":"Chat history","text":text},
            "itemCount":projected.len(),
            "boundaryCursor":cursor.map(|(epoch,seq)| json!({"epoch":epoch,"seq":seq})),
            "boundaryMessageId":message
        }))
    }
}

fn assistant_boundary(db: &Connection, agent: &str, id: &str) -> Result<i64> {
    // Find the latest native ID without loading text after the checkpoint.
    let mut stmt = db.prepare_cached(
        "SELECT seq,CASE WHEN kind IN ('assistant_message','text_delta')
              THEN coalesce(json_extract(data,'$.messageId'),json_extract(data,'$.message_id')) END
         FROM timeline WHERE agent_id=?1 AND retired_by IS NULL
         ORDER BY seq DESC LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![agent, MAX_ROWS as i64 + 1])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        ensure!(count <= MAX_ROWS, "Fork history exceeds the row limit.");
        if field(row, 1)? == Some(id) {
            return Ok(row.get(0)?);
        }
    }
    anyhow::bail!(MESSAGE_ERROR)
}

fn parse_cursor(value: &Value) -> Result<(&str, i64)> {
    let epoch = value["epoch"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .context(CURSOR_ERROR)?;
    let seq = value["seq"]
        .as_i64()
        .filter(|&seq| seq >= 0)
        .context(CURSOR_ERROR)?;
    Ok((epoch, seq))
}

fn field<'row>(row: &'row Row<'_>, index: usize) -> Result<Option<&'row str>> {
    Ok(match row.get_ref(index)? {
        ValueRef::Text(value) => Some(std::str::from_utf8(value)?),
        _ => None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    User,
    Assistant,
    Reasoning,
    Tool,
    Hidden,
}

impl Kind {
    fn parse(kind: &str) -> Option<Self> {
        Some(match kind {
            "user_message" => Self::User,
            "assistant_message" | "text_delta" => Self::Assistant,
            "reasoning" | "reasoning_delta" => Self::Reasoning,
            "tool_call" => Self::Tool,
            "provider_switch" | "failed" | "interrupted" | "steer_uncertain" | "error"
            | "compaction" | "todo" => Self::Hidden,
            _ => return None,
        })
    }

    fn tool_label(self, name: Option<&str>) -> &'static str {
        if self != Self::Tool {
            return "";
        }
        // Record only a recognized category; provider names, parameters, and results are private.
        match name {
            Some("read_file") => "[Read]",
            Some("write_file" | "edit_file" | "apply_patch") => "[Edit]",
            Some("bash" | "shell" | "run_command") => "[Shell]",
            Some("search" | "grep" | "rg") => "[Search]",
            _ => "[Tool]",
        }
    }
}

struct Projected {
    kind: Kind,
    end: i64,
    text: String,
    message: Option<String>,
    turn: Option<String>,
    prompt: bool,
    tool: &'static str,
}

fn render(rows: &[Projected], title: &str, cwd: &str) -> String {
    let mut output = "<chat-history-summary>\nChat history from a previous Paseo agent.".to_owned();
    for (label, metadata) in [("\nSource agent: ", title), ("\nSource directory: ", cwd)] {
        let metadata = metadata.trim_matches(js_space);
        if !metadata.is_empty() {
            output.push_str(label);
            prefix(&mut output, metadata.chars(), MAX_METADATA);
        }
    }
    output.push_str("\n\n");

    let entries: Vec<_> = rows
        .iter()
        .filter_map(|r| {
            let text = r.text.trim_matches(js_space);
            match r.kind {
                Kind::User => Some(("[User] ", text)),
                Kind::Assistant if !text.is_empty() => Some(("[Assistant] ", text)),
                Kind::Tool => Some(("", r.tool)),
                _ => None,
            }
        })
        .collect();
    let available = MAX_OUTPUT - output.encode_utf16().count() - CLOSE.len();
    if entries.is_empty() {
        output.push_str("No chat history to display.");
    } else {
        fit(&mut output, &entries, available);
    }
    output.push_str(CLOSE);
    output
}

fn fit(output: &mut String, entries: &[(&str, &str)], available: usize) {
    let sizes: Vec<_> = entries
        .iter()
        .map(|(label, text)| label.len() + text.encode_utf16().count())
        .collect();
    let full = sizes.iter().sum::<usize>() + entries.len() - 1;
    let mut first = 0;
    if full > available {
        output.push_str(OMITTED);
        let mut remaining = available - OMITTED.len();
        first = entries.len();
        for (index, &size) in sizes.iter().enumerate().rev() {
            let need = size + usize::from(first < entries.len());
            if need > remaining {
                break;
            }
            remaining -= need;
            first = index;
        }
        if first == entries.len() {
            let &(label, text) = entries.last().expect("nonempty history");
            let characters = label.chars().chain(text.chars());
            let spare = remaining - PARTIAL.len();
            let head = spare.div_ceil(2);
            prefix(output, characters.clone(), head);
            output.push_str(PARTIAL);
            let mut tail = String::new();
            prefix(&mut tail, characters.rev(), spare - head);
            output.extend(tail.chars().rev());
            return;
        }
    }
    for (offset, &(label, text)) in entries[first..].iter().enumerate() {
        if offset > 0 {
            output.push('\n');
        }
        output.push_str(label);
        output.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workspace;

    const AGENT: &str = "fixture";

    fn fixture() -> Result<(tempfile::TempDir, Store)> {
        let temp = tempfile::tempdir()?;
        let mut db = Store::open(&temp.path().join("host.db"))?;
        let cwd = temp.path().to_string_lossy().into_owned();
        let project = db.register(&cwd, "source", false)?;
        let workspace = db.create_workspace(
            "fork-context-workspace",
            Workspace {
                id: String::new(),
                project_id: project.id,
                name: "Source workspace".into(),
                cwd,
                kind: "directory".into(),
                archived: false,
                background: false,
            },
        )?;
        db.0.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,background)
             VALUES (?1,?2,'codex','Source agent','running',0)",
            params![AGENT, workspace.id],
        )?;
        Ok((temp, db))
    }

    #[test]
    fn forks_at_prompt_and_merged_partial_reply_without_future_or_private_data() -> Result<()> {
        let (_temp, mut db) = fixture()?;
        let initial = db.record(
            AGENT,
            "user_message",
            json!({"text":"Begin","images":["IMAGE PRIVATE"]}),
        )?;
        db.record(AGENT, "reasoning_delta", json!({"text":"THOUGHT PRIVATE"}))?;
        db.record(
            AGENT,
            "tool_call",
            json!({"name":"read_file","detail":{"token":"TOOL PRIVATE"}}),
        )?;
        let middle = db.record(
            AGENT,
            "text_delta",
            json!({"text":"Partial ","messageId":"reply"}),
        )?;
        let reply = db.record(
            AGENT,
            "text_delta",
            json!({"text":"answer.","messageId":"reply"}),
        )?;
        db.record(
            AGENT,
            "user_message",
            json!({"text":"Future","steered":true}),
        )?;
        db.record(
            AGENT,
            "text_delta",
            json!({"text":"Future answer","messageId":"later"}),
        )?;

        let (_, epoch) = db.timeline_binding(AGENT)?;
        let bad = db.fork_context(
            AGENT,
            &json!({"boundaryCursor":{"seq":middle.seq,"epoch":epoch}}),
        );
        assert_eq!(bad.unwrap_err().to_string(), CURSOR_ERROR);
        let cursor = json!({"seq":reply.seq,"epoch":epoch});
        let partial = db.fork_context(AGENT, &json!({"boundaryCursor":cursor}))?;
        assert_eq!(partial["itemCount"], 4);
        assert_eq!(partial["boundaryCursor"], cursor);
        assert!(partial["boundaryMessageId"].is_null());
        let text = partial["attachment"]["text"].as_str().unwrap();
        assert!(text.contains("[User] Begin\n[Read]\n[Assistant] Partial answer."));
        for forbidden in ["Future", "PRIVATE"] {
            assert!(!text.contains(forbidden));
        }
        let by_message = db.fork_context(AGENT, &json!({"boundaryMessageId":" reply "}))?;
        assert_eq!(by_message["attachment"], partial["attachment"]);
        assert_eq!(by_message["boundaryMessageId"], "reply");

        let prompt = format!("prompt:{}", initial.seq);
        let first = db.fork_context(AGENT, &json!({"boundaryMessageId":prompt}))?;
        assert_eq!(first["boundaryMessageId"], prompt);
        assert_eq!(first["itemCount"], 1);
        let text = first["attachment"]["text"].as_str().unwrap();
        assert!(text.contains("[User] Begin\n</chat-history-summary>"));
        assert!(!text.contains("[Read]"));

        Ok(())
    }

    #[test]
    fn rejects_retired_unknown_and_steered_boundaries() -> Result<()> {
        let (_temp, mut db) = fixture()?;
        let retired = db.record(
            AGENT,
            "assistant_message",
            json!({"text":"Retired","messageId":"retired"}),
        )?;
        let steered = db.record(
            AGENT,
            "user_message",
            json!({"text":"Live steer","steered":true}),
        )?;
        db.0.execute(
            "UPDATE timeline SET retired_by=?1 WHERE agent_id=?2 AND seq=?3",
            params![steered.seq, AGENT, retired.seq],
        )?;
        db.0.execute("UPDATE agents SET epoch=epoch+1 WHERE id=?1", [AGENT])?;
        let (_, epoch) = db.timeline_binding(AGENT)?;
        for request in [
            json!({"boundaryCursor":{"seq":steered.seq,"epoch":"stale"}}),
            json!({"boundaryCursor":{"seq":retired.seq,"epoch":epoch}}),
            json!({"boundaryCursor":{"seq":999,"epoch":epoch}}),
            json!({"boundaryCursor":{"seq":"1","epoch":epoch}}),
        ] {
            assert_eq!(
                db.fork_context(AGENT, &request).unwrap_err().to_string(),
                CURSOR_ERROR
            );
        }
        assert_eq!(
            db.fork_context(AGENT, &json!({"boundaryMessageId":"retired"}))
                .unwrap_err()
                .to_string(),
            MESSAGE_ERROR
        );
        assert!(
            db.fork_context(
                AGENT,
                &json!({"boundaryMessageId":format!("prompt:{}",steered.seq)})
            )
            .is_err()
        );
        let result = db.fork_context(AGENT, &json!({}))?;
        assert_eq!(result["itemCount"], 1);
        assert!(
            !result["attachment"]["text"]
                .as_str()
                .unwrap()
                .contains("Retired")
        );
        Ok(())
    }

    #[test]
    fn native_id_forks_at_latest_committed_match_without_loading_later_output() -> Result<()> {
        let (_temp, mut db) = fixture()?;
        db.record(
            AGENT,
            "assistant_message",
            json!({"text":"Previous use","messageId":"reply"}),
        )?;
        db.record(AGENT, "completed", json!({}))?;
        db.record(AGENT, "user_message", json!({"text":"Next prompt"}))?;
        let answer = db.record(
            AGENT,
            "assistant_message",
            json!({"text":"Committed answer","messageId":"reply"}),
        )?;
        db.record(AGENT, "completed", json!({}))?;
        db.0.execute(
            "INSERT INTO timeline(agent_id,seq,kind,data)
             VALUES (?1,?2,'assistant_message',json_object('text',printf('%.*c',?3,'x')))",
            params![AGENT, answer.seq + 2, MAX_INPUT as i64 + 1],
        )?;
        let result = db.fork_context(AGENT, &json!({"boundaryMessageId":"reply"}))?;
        assert_eq!(result["itemCount"], 3);
        assert!(
            result["attachment"]["text"]
                .as_str()
                .unwrap()
                .ends_with("Committed answer\n</chat-history-summary>")
        );
        assert_eq!(
            db.fork_context(AGENT, &json!({})).unwrap_err().to_string(),
            "Fork history exceeds the text limit."
        );
        Ok(())
    }

    #[test]
    fn caps_utf16_output_and_rejects_over_limit_raw_history() -> Result<()> {
        let (_temp, mut db) = fixture()?;
        let latest = db.record(
            AGENT,
            "assistant_message",
            json!({
                "text":format!("Start{}End", "\u{1f44b}".repeat(100_000))
            }),
        )?;
        let result = db.fork_context(AGENT, &json!({}))?;
        let text = result["attachment"]["text"].as_str().unwrap();
        assert_eq!(text.encode_utf16().count(), MAX_OUTPUT);
        assert!(text.contains("[Assistant] Start"));
        assert!(text.contains("[Message truncated]"));
        assert!(text.ends_with("End\n</chat-history-summary>"));
        let (_, epoch) = db.timeline_binding(AGENT)?;
        db.0.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?1)
             INSERT INTO timeline(agent_id,seq,kind,data) SELECT ?2,?3+i,'native','{}' FROM n",
            params![MAX_ROWS as i64, AGENT, latest.seq],
        )?;
        assert_eq!(
            db.fork_context(AGENT, &json!({})).unwrap_err().to_string(),
            "Fork history exceeds the row limit."
        );
        let older = db.fork_context(
            AGENT,
            &json!({"boundaryCursor":{"epoch":epoch,"seq":latest.seq}}),
        )?;
        assert_eq!(older["attachment"], result["attachment"]);
        Ok(())
    }
}
