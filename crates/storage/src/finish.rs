//! Bounded state for waiting on a visible conversation.
use super::{Agent, OptionalExtension, Result, Store, ensure, params};

#[derive(Debug)]
pub struct FinishState {
    pub agent: Agent,
    pub last_message: Option<String>,
    pub error: Option<String>,
}

const MAX_TAIL_ROWS: i64 = 4096;
const MAX_MESSAGE_BYTES: usize = 256 * 1024;
const MAX_ERROR_BYTES: usize = 8192;

impl Store {
    pub fn resolve_agent_id(&self, identifier: &str) -> Result<String> {
        self.resolve_scoped_agent_id(identifier, None)
    }

    pub fn resolve_scoped_agent_id(
        &self,
        identifier: &str,
        workspace: Option<&str>,
    ) -> Result<String> {
        let value = identifier.trim();
        ensure!(!value.is_empty(), "Agent identifier cannot be empty");
        if let Some(id) = self
            .0
            .prepare_cached(
                "SELECT id FROM agents WHERE id=?1 AND internal=0
                 AND (?2 IS NULL OR workspace_id=?2)",
            )?
            .query_row(params![value, workspace], |row| row.get(0))
            .optional()?
        {
            return Ok(id);
        }

        // A full ID never falls through to a title, even when unknown.
        if full_id(value) {
            anyhow::bail!("Agent not found: {value}");
        }

        let upper = prefix_end(value);
        let prefixes: Vec<String> = if let Some(upper) = upper.as_ref() {
            self.0
                .prepare_cached(
                    "SELECT id FROM agents WHERE id>=?1 AND id<?2 AND internal=0
                     AND (?3 IS NULL OR workspace_id=?3) ORDER BY id LIMIT 6",
                )?
                .query_map(params![value, upper, workspace], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        } else {
            self.0
                .prepare_cached(
                    "SELECT id FROM agents WHERE id>=?1 AND internal=0
                     AND (?2 IS NULL OR workspace_id=?2) ORDER BY id LIMIT 6",
                )?
                .query_map(params![value, workspace], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        if let Some(id) = unique(value, "identifier", prefixes)? {
            return Ok(id);
        }

        let titles = self
            .0
            .prepare_cached(
                "SELECT id FROM agents WHERE title=?1 AND internal=0
                 AND (?2 IS NULL OR workspace_id=?2) ORDER BY id LIMIT 6",
            )?
            .query_map(params![value, workspace], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        unique(value, "title", titles)?.ok_or_else(|| anyhow::anyhow!("Agent not found: {value}"))
    }

    pub fn finish_state(&self, id: &str) -> Result<FinishState> {
        let agent = self.agent(id)?;
        let state = FinishState {
            agent,
            last_message: None,
            error: None,
        };
        if matches!(state.agent.status.as_str(), "running" | "initializing") {
            // Polling pending work must not read its history.
            return Ok(state);
        }
        let last_user = self
            .0
            .prepare_cached(
                "SELECT seq FROM timeline WHERE agent_id=?1 AND retired_by IS NULL
             AND kind='user_message' ORDER BY seq DESC LIMIT 1",
            )?
            .query_row([id], |r| r.get::<_, i64>(0))
            .optional()?;
        self.finish_tail(state, last_user.unwrap_or(i64::MIN), i64::MAX)
    }

    /// A later, unrelated prompt must not become the answer to a retried run.
    /// Preserve only live history: an interrupted or retired turn has no result.
    pub fn prior_run_output(&self, id: &str) -> Result<Option<String>> {
        let row = self
            .0
            .query_row(
                "SELECT r.start_seq,r.end_seq,first.retired_by IS NULL AND last.retired_by IS NULL
                 AND first.kind='user_message' AND last.kind='completed'
             FROM run_output_turn r
             LEFT JOIN timeline first ON first.agent_id=r.agent_id AND first.seq=r.start_seq
             LEFT JOIN timeline last ON last.agent_id=r.agent_id AND last.seq=r.end_seq
             WHERE r.agent_id=?1 AND r.end_seq IS NOT NULL
               AND (first.retired_by IS NOT NULL OR last.retired_by IS NOT NULL OR EXISTS(
                    SELECT 1 FROM timeline t WHERE t.agent_id=r.agent_id AND t.seq>r.end_seq
                    AND t.kind='user_message' AND t.retired_by IS NULL))",
                [id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<bool>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((start, end, valid)) = row else {
            return Ok(None);
        };
        ensure!(valid == Some(true), "structured turn no longer available");
        let mut agent = self.agent(id)?;
        agent.status = "idle".into();
        let state = self.finish_tail(
            FinishState {
                agent,
                last_message: None,
                error: None,
            },
            start,
            end,
        )?;
        Ok(Some(state.last_message.unwrap_or_default()))
    }

    fn finish_tail(&self, mut state: FinishState, start: i64, end: i64) -> Result<FinishState> {
        let wants_error = state.agent.status == "error";
        // Limit the indexed suffix before extracting JSON. Ignored events still
        // count towards the window so very long tool streams stay bounded.
        let mut tail = self.0.prepare_cached(
            "SELECT kind,
                    CASE WHEN kind IN ('assistant_message','text_delta')
                         AND json_type(data,'$.text')='text'
                         THEN substr(json_extract(data,'$.text'), -?3) END,
                    CASE WHEN kind IN ('assistant_message','text_delta','notification')
                         THEN json_extract(data,'$.paseo.turnId') END,
                    CASE WHEN kind IN ('assistant_message','text_delta')
                         THEN json_extract(data,'$.messageId') END,
                    CASE WHEN ?4 AND kind IN ('failed','interrupted','turn_failed','error')
                         THEN substr(CASE
                           WHEN json_type(data,'$.message')='text' THEN json_extract(data,'$.message')
                           WHEN json_type(data,'$.error')='text' THEN json_extract(data,'$.error')
                           WHEN json_type(data,'$.reason')='text' THEN json_extract(data,'$.reason')
                         END, 1, ?5)
                    END
             FROM timeline INDEXED BY active_timeline
             WHERE agent_id=?1 AND seq>?2 AND seq<=?7 AND retired_by IS NULL
             ORDER BY seq DESC LIMIT ?6",
        )?;
        let mut rows = tail.query(params![
            state.agent.id,
            start,
            MAX_MESSAGE_BYTES as i64,
            wants_error,
            MAX_ERROR_BYTES as i64,
            MAX_TAIL_ROWS,
            end
        ])?;
        let mut error_open = wants_error;
        let mut reading = true;
        let mut saw_terminal = false;
        let mut chunks = Vec::new();
        let mut bytes_left = MAX_MESSAGE_BYTES;
        let (mut next_turn, mut next_message) = (None, None);
        while let Some(row) = rows.next()? {
            let kind = row.get_ref(0)?.as_str()?;
            if error_open && matches!(kind, "failed" | "interrupted" | "turn_failed" | "error") {
                let message: Option<String> = row.get(4)?;
                state.error = message.and_then(|mut message| {
                    message.truncate(message.floor_char_boundary(MAX_ERROR_BYTES));
                    (!message.trim().is_empty()).then_some(message)
                });
                error_open = false;
            }
            if error_open
                && matches!(
                    kind,
                    "completed" | "cancelled" | "turn_completed" | "turn_canceled"
                )
            {
                error_open = false;
            }
            if matches!(
                kind,
                "completed"
                    | "cancelled"
                    | "failed"
                    | "interrupted"
                    | "turn_completed"
                    | "turn_canceled"
                    | "turn_failed"
            ) {
                if saw_terminal {
                    break;
                }
                saw_terminal = true;
            }
            if reading {
                match kind {
                    "assistant_message" | "text_delta" => {
                        let turn = string_column(row, 2)?;
                        let message = string_column(row, 3)?;
                        if !chunks.is_empty()
                            && (turn != next_turn
                                || (next_message.is_some() && message != next_message))
                        {
                            reading = false;
                        } else if let Some(text) = row.get::<_, Option<String>>(1)? {
                            let start =
                                text.ceil_char_boundary(text.len().saturating_sub(bytes_left));
                            bytes_left -= text.len() - start;
                            chunks.push(text[start..].to_owned());
                            next_turn = turn;
                            next_message = message;
                            reading = start == 0 && bytes_left > 0;
                        }
                    }
                    "notification" if next_message.is_some() => {
                        let turn = string_column(row, 2)?;
                        if turn.is_some() && turn != next_turn {
                            reading = false;
                        }
                    }
                    "session_started" | "usage_updated" | "native" | "rewind" => {}
                    _ if !chunks.is_empty() => reading = false,
                    _ => {}
                }
            }
            if !reading && !error_open {
                break;
            }
        }
        if !chunks.is_empty() {
            state.last_message = Some(chunks.into_iter().rev().collect());
        }
        if wants_error && state.error.is_none() {
            state.error = Some("Agent failed".into());
        }
        Ok(state)
    }
}

fn string_column(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<String>> {
    Ok(row.get_ref(index)?.as_str().ok().map(str::to_owned))
}

fn unique(value: &str, field: &str, matches: Vec<String>) -> Result<Option<String>> {
    if matches.len() > 1 {
        let mut sample = matches
            .iter()
            .take(5)
            .map(|id| id.chars().take(8).collect::<String>())
            .collect::<Vec<_>>();
        if matches.len() > 5 {
            sample.push("...".into());
        }
        anyhow::bail!(
            "Agent {field} \"{value}\" is ambiguous ({})",
            sample.join(", ")
        );
    }
    Ok(matches.into_iter().next())
}

fn full_id(id: &str) -> bool {
    if let Some(suffix) = id.strip_prefix("agt_") {
        return suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit());
    }
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

// SQLite's BINARY order follows UTF-8 scalar order. Taking the successor of
// the last scalar gives exclusive range bounds without interpreting glob syntax.
fn prefix_end(prefix: &str) -> Option<String> {
    for (index, point) in prefix.char_indices().rev() {
        if point != char::MAX {
            let next = if point == '\u{d7ff}' {
                '\u{e000}'
            } else {
                char::from_u32(u32::from(point) + 1)?
            };
            let mut end = prefix[..index].to_owned();
            end.push(next);
            return Some(end);
        }
    }
    None
}
