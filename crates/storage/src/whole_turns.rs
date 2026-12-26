//! Bounded whole-turn timeline paging.
use super::{Event, Store, Window, records};
use anyhow::{Result, ensure};
use rusqlite::{Connection, Row, params};

const MAX_ROWS: usize = 4096;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const ROW_LIMIT: &str = "Whole-turn timeline exceeds the row limit.";
const BYTE_LIMIT: &str = "Whole-turn timeline exceeds the byte limit.";

impl Store {
    /// Extend a tail or before page to the boundaries of the selected turns.
    pub fn turn_window(
        &self,
        agent: &str,
        direction: &str,
        seq: Option<i64>,
        epoch: Option<&str>,
        limit: usize,
    ) -> Result<Window> {
        let transaction = self
            .0
            .is_autocommit()
            .then(|| self.0.unchecked_transaction())
            .transpose()?;
        let tx = &self.0;
        let base = self.window_bounds(agent, direction, seq, epoch)?;
        let events = if direction == "after" && !base.stale && !base.gap {
            let limit = if limit == 0 { 1000 } else { limit.min(1000) };
            read_events(
                tx,
                agent,
                seq.unwrap_or(0).max(0).saturating_add(1),
                base.last,
                limit,
            )?
        } else {
            let before = direction == "before" && !base.stale;
            let upper = if before {
                seq.map_or(base.last, |seq| seq.saturating_sub(1).min(base.last))
            } else {
                base.last
            };
            let mut inspected = 0;
            if let Some((start, right)) = left_edge(tx, agent, upper, limit, &mut inspected)? {
                let end = if before {
                    right_edge(tx, agent, upper, base.last, right, &mut inspected)?
                } else {
                    base.last
                };
                read_events(tx, agent, start, end, MAX_ROWS + 1)?
            } else {
                Vec::new()
            }
        };
        if let Some(tx) = transaction {
            tx.commit()?;
        }
        Ok(Window { events, ..base })
    }
}

const SHAPE: &str = "
 SELECT seq,CASE
          WHEN kind='native' AND json_extract(data,'$.kind') IN
            ('mock_tool_call','mock_submission_tool','mock_overview_tool','hoplite_workspace_phase',
             'muse_tool_call','codex_sub_agent')
            THEN 'tool_call'
          WHEN kind='native' AND json_extract(data,'$.kind') IN ('item/started','item/completed')
             AND json_extract(data,'$.payload.params.item.type') IN
               ('commandExecution','fileChange','webSearch','mcpToolCall','dynamicToolCall','plan')
            THEN 'tool_call'
          WHEN kind='native' AND json_extract(data,'$.kind')='session/update'
             AND json_extract(data,'$.payload.params.update.sessionUpdate') IN ('tool_call','tool_call_update')
            THEN 'tool_call'
          ELSE kind END,
   CASE WHEN kind='user_message' THEN json_type(data,'$.steered') IS 'true'
        WHEN kind='tool_call' THEN json_extract(data,'$.name') IN
          ('heartbeat','agent_message','agent_finished','agent_errored','agent_needs_permission','agent_closed')
        ELSE 0 END,
   CASE WHEN kind NOT IN ('native','session_started','usage_updated','completed','cancelled')
        THEN coalesce(json_extract(data,'$.paseo.turnId'),json_extract(data,'$.turnId'),json_extract(data,'$.turn_id')) END,
   CASE WHEN kind IN ('assistant_message','text_delta','reasoning','reasoning_delta')
        THEN coalesce(json_extract(data,'$.messageId'),json_extract(data,'$.message_id')) END,
   CASE WHEN kind NOT IN ('native','session_started','usage_updated','completed','cancelled')
          AND json_type(data,'$.paseo.seqEnd')='integer' THEN json_extract(data,'$.paseo.seqEnd') END
 FROM timeline WHERE agent_id=?1 AND retired_by IS NULL";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    User,
    Assistant,
    Reasoning,
    Tool,
    Switch,
    Rewind,
    Other,
    Hidden,
}

#[derive(Clone)]
struct Shape {
    seq: i64,
    end: i64,
    kind: Kind,
    trigger: bool,
    turn: Option<String>,
    message: Option<String>,
}

impl Shape {
    fn read(row: &Row<'_>) -> Result<Self> {
        let seq: i64 = row.get(0)?;
        let kind = match row.get_ref(1)?.as_str()? {
            "user_message" => Kind::User,
            "assistant_message" | "text_delta" => Kind::Assistant,
            "reasoning" | "reasoning_delta" => Kind::Reasoning,
            "tool_call" => Kind::Tool,
            "provider_switch" => Kind::Switch,
            "rewind" => Kind::Rewind,
            "error"
            | "failed"
            | "interrupted"
            | "steer_uncertain"
            | "compaction"
            | "todo"
            | "handled_user_message"
            | "handled_assistant_message" => Kind::Other,
            _ => Kind::Hidden,
        };
        let flag: Option<bool> = row.get(2)?;
        let key = |i| -> Result<Option<String>> {
            Ok(row
                .get_ref(i)?
                .as_str()
                .ok()
                .filter(|v| !v.is_empty() && v.len() <= 512)
                .map(str::to_owned))
        };
        Ok(Self {
            seq,
            end: row.get::<_, Option<i64>>(5)?.unwrap_or(seq).max(seq),
            trigger: (kind == Kind::User && !flag.unwrap_or(false))
                || (kind == Kind::Tool && flag.unwrap_or(false)),
            turn: key(3)?,
            message: key(4)?,
            kind,
        })
    }

    fn visible(&self) -> bool {
        !matches!(self.kind, Kind::Hidden | Kind::Rewind)
    }
}

fn continues(previous: &Shape, next: &Shape) -> bool {
    if previous.kind == Kind::Rewind || matches!(next.kind, Kind::Rewind | Kind::Switch) {
        return false;
    }
    if previous.kind == Kind::Switch {
        // Pilsner emits the switch immediately before the triggering new-provider prompt.
        return next.kind == Kind::User || !next.trigger;
    }
    if let (Some(a), Some(b)) = (&previous.turn, &next.turn) {
        return a == b;
    }
    !next.trigger
}

fn coalesces(previous: &Shape, next: &Shape) -> bool {
    matches!(previous.kind, Kind::Assistant | Kind::Reasoning)
        && previous.kind == next.kind
        && previous.end.checked_add(1) == Some(next.seq)
        && previous.turn == next.turn
        && previous.message == next.message
}

fn left_edge(
    db: &Connection,
    agent: &str,
    upper: i64,
    limit: usize,
    inspected: &mut usize,
) -> Result<Option<(i64, Option<Shape>)>> {
    let mut stmt = db.prepare_cached(&format!("{SHAPE} AND seq<=?2 ORDER BY seq DESC LIMIT ?3"))?;
    let mut rows = stmt.query(params![agent, upper, MAX_ROWS as i64 + 2])?;
    let mut next: Option<Shape> = None;
    let mut right = None;
    let mut first_raw = None;
    let mut first_significant = None;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let shape = Shape::read(row)?;
        let reached = limit > 0 && count >= limit;
        if shape.kind != Kind::Hidden
            && reached
            && next.as_ref().is_some_and(|next| !continues(&shape, next))
        {
            return Ok(first_significant.map(|start| (start, right)));
        }
        *inspected += 1;
        ensure!(*inspected <= MAX_ROWS, ROW_LIMIT);
        first_raw = Some(seq);
        if shape.kind == Kind::Hidden {
            continue;
        }
        if right.is_none() {
            right = Some(shape.clone());
        }
        first_significant = Some(seq);
        if shape.visible() && !next.as_ref().is_some_and(|next| coalesces(&shape, next)) {
            count += 1;
        }
        next = Some(shape);
    }
    Ok(first_raw.map(|start| (start, right)))
}

fn right_edge(
    db: &Connection,
    agent: &str,
    upper: i64,
    latest: i64,
    mut previous: Option<Shape>,
    inspected: &mut usize,
) -> Result<i64> {
    // The cursor and returned rows use stored sequences. An imported Paseo span
    // can end at a number now used by a different, native Pilsner row.
    let mut end = upper.min(latest);
    if previous.is_none() || end >= latest {
        return Ok(end);
    }
    // Start from the original boundary and include the whole selected turn,
    // but stop at the next trigger even when its turn is large.
    let mut stmt = db.prepare_cached(&format!("{SHAPE} AND seq>?2 ORDER BY seq LIMIT ?3"))?;
    let mut rows = stmt.query(params![agent, upper, MAX_ROWS as i64 + 2])?;
    while let Some(row) = rows.next()? {
        let shape = Shape::read(row)?;
        if shape.kind != Kind::Hidden
            && previous
                .as_ref()
                .is_some_and(|previous| !continues(previous, &shape))
        {
            break;
        }
        *inspected += 1;
        ensure!(*inspected <= MAX_ROWS, ROW_LIMIT);
        end = shape.seq;
        if shape.kind != Kind::Hidden {
            previous = Some(shape);
        }
    }
    Ok(end)
}

fn read_events(
    db: &Connection,
    agent: &str,
    start: i64,
    end: i64,
    limit: usize,
) -> Result<Vec<Event>> {
    let mut stmt = db.prepare_cached(
        "SELECT * FROM timeline WHERE agent_id=?1 AND retired_by IS NULL
         AND seq BETWEEN ?2 AND ?3 ORDER BY seq LIMIT ?4",
    )?;
    let mut rows = stmt.query(params![agent, start, end, limit as i64])?;
    let mut events = Vec::new();
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        ensure!(events.len() < MAX_ROWS, ROW_LIMIT);
        bytes += row.get_ref(3)?.as_str()?.len();
        ensure!(bytes <= MAX_BYTES, BYTE_LIMIT);
        events.push(records::event(row)?);
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workspace;
    use serde_json::{Value, json};

    const AGENT: &str = "fixture";

    fn fixture() -> Result<(tempfile::TempDir, Store)> {
        let temp = tempfile::tempdir()?;
        let mut db = Store::open(&temp.path().join("host.db"))?;
        let cwd = temp.path().to_string_lossy().into_owned();
        let project = db.register(&cwd, "source", false)?;
        let workspace = db.create_workspace(
            "whole-win-fixture",
            Workspace {
                id: String::new(),
                project_id: project.id,
                name: "Source".into(),
                cwd,
                kind: "directory".into(),
                archived: false,
                background: false,
            },
        )?;
        db.0.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,background)
             VALUES (?1,?2,'codex','Fixture','idle',0)",
            params![AGENT, workspace.id],
        )?;
        Ok((temp, db))
    }

    fn add(db: &mut Store, events: impl IntoIterator<Item = (&'static str, Value)>) -> Result<()> {
        for (kind, data) in events {
            db.record(AGENT, kind, data)?;
        }
        Ok(())
    }

    fn seqs(window: &Window) -> Vec<i64> {
        window.events.iter().map(|e| e.seq).collect()
    }

    #[test]
    fn before_completes_both_edges_without_pulling_the_next_turn_and_after_is_incremental()
    -> Result<()> {
        let (_temp, mut db) = fixture()?;
        add(
            &mut db,
            [
                ("user_message", json!({"text":"First"})),
                ("text_delta", json!({"text":"Part "})),
                ("text_delta", json!({"text":"one"})),
                ("native", json!({"content":"hidden"})),
                ("user_message", json!({"text":"Steer","steered":true})),
                ("text_delta", json!({"text":"Part two"})),
                ("completed", json!({})),
                ("user_message", json!({"text":"Second"})),
                ("text_delta", json!({"text":"Next reply"})),
                ("usage_updated", json!({"usage":{}})),
            ],
        )?;
        let (_, epoch) = db.timeline_binding(AGENT)?;
        let before = db.turn_window(AGENT, "before", Some(4), Some(&epoch), 1)?;
        assert_eq!(seqs(&before), (1..=7).collect::<Vec<_>>());
        let tail = db.turn_window(AGENT, "tail", None, None, 1)?;
        assert_eq!(seqs(&tail), [8, 9, 10]);
        let incremental = db.turn_window(AGENT, "after", Some(2), Some(&epoch), 1)?;
        assert_eq!(seqs(&incremental), [3]);
        let stale = db.turn_window(AGENT, "before", Some(1), Some("stale"), 1)?;
        assert!(stale.stale);
        assert_eq!(seqs(&stale), [8, 9, 10]);
        Ok(())
    }

    #[test]
    fn visible_native_tool_rows_count_toward_whole_turn_page_size() -> Result<()> {
        let (_temp, mut db) = fixture()?;
        add(
            &mut db,
            [
                ("user_message", json!({"text":"Older"})),
                ("text_delta", json!({"text":"Older reply"})),
                ("user_message", json!({"text":"New"})),
                ("native", json!({"kind":"mock_tool_call"})),
                ("native", json!({"kind":"other_internal_event"})),
                ("text_delta", json!({"text":"New reply"})),
            ],
        )?;
        assert_eq!(
            seqs(&db.turn_window(AGENT, "tail", None, None, 3)?),
            [3, 4, 5, 6]
        );
        assert_eq!(
            seqs(&db.turn_window(AGENT, "tail", None, None, 4)?),
            [1, 2, 3, 4, 5, 6]
        );
        Ok(())
    }

    #[test]
    fn provider_switches_and_retired_gaps_preserve_live_boundaries() -> Result<()> {
        let (_temp, mut db) = fixture()?;
        add(
            &mut db,
            [
                ("user_message", json!({"text":"Older"})),
                ("text_delta", json!({"text":"Retired"})),
                ("rewind", json!({"retireFromSeq":2})),
                (
                    "provider_switch",
                    json!({"fromProvider":"codex","toProvider":"pi"}),
                ),
                ("user_message", json!({"text":"New provider"})),
                ("native", json!({"hidden":true})),
                ("text_delta", json!({"text":"New reply"})),
            ],
        )?;
        db.0.execute(
            "UPDATE timeline SET retired_by=3 WHERE agent_id=?1 AND seq=2",
            [AGENT],
        )?;
        db.0.execute("UPDATE agents SET archived=1 WHERE id=?1", [AGENT])?;
        assert_eq!(
            seqs(&db.turn_window(AGENT, "tail", None, None, 1)?),
            [4, 5, 6, 7]
        );
        assert_eq!(
            seqs(&db.turn_window(AGENT, "before", Some(5), None, 1)?),
            [4, 5, 6, 7]
        );
        assert_eq!(
            seqs(&db.turn_window(AGENT, "before", Some(3), None, 1)?),
            [1]
        );
        let full = db.turn_window(AGENT, "tail", None, None, 0)?;
        assert_eq!(seqs(&full), [1, 3, 4, 5, 6, 7]);
        assert_eq!((full.first, full.last), (1, 7));
        Ok(())
    }

    #[test]
    fn canonical_imported_turn_ids_keep_steers_together_and_split_distinct_turns() -> Result<()> {
        let (_temp, mut db) = fixture()?;
        add(
            &mut db,
            [
                (
                    "user_message",
                    json!({"text":"First","paseo":{"turnId":"a"}}),
                ),
                (
                    "user_message",
                    json!({"text":"Steer","paseo":{"turnId":"a"}}),
                ),
                (
                    "assistant_message",
                    json!({"text":"Reply","paseo":{"turnId":"a"}}),
                ),
                (
                    "assistant_message",
                    json!({"text":"Background reply","paseo":{"turnId":"b"}}),
                ),
            ],
        )?;
        assert_eq!(seqs(&db.turn_window(AGENT, "tail", None, None, 1)?), [4]);
        assert_eq!(
            seqs(&db.turn_window(AGENT, "before", Some(3), None, 1)?),
            [1, 2, 3]
        );
        Ok(())
    }

    #[test]
    fn imported_source_span_does_not_pull_in_the_following_native_turn() -> Result<()> {
        let (temp, mut db) = fixture()?;
        db.0.execute(
            "INSERT INTO timeline(agent_id,seq,kind,data) VALUES
            (?1,1,'user_message',json(?2)),(?1,2,'assistant_message',json(?3))",
            params![
                AGENT,
                json!({"text":"Old prompt","paseo":{"seqEnd":1,"turnId":"old"}}).to_string(),
                json!({"text":"Old streamed reply","paseo":{"seqEnd":3,"turnId":"old"}})
                    .to_string(),
            ],
        )?;
        let old_head = db.timeline_head(AGENT)?.unwrap();
        assert_eq!(old_head.seq, 2);
        let next = db.record(AGENT, "user_message", json!({"text":"Next prompt"}))?;
        let reply = db.record(AGENT, "text_delta", json!({"text":"Next reply"}))?;
        assert_eq!((next.seq, reply.seq), (3, 4));
        drop(db);

        let db = Store::open(&temp.path().join("host.db"))?;
        let before = db.turn_window(AGENT, "before", Some(next.seq), Some(&old_head.epoch), 1)?;
        assert_eq!(seqs(&before), [1, 2]);
        assert_eq!(before.events[1].data["paseo"]["seqEnd"], 3);
        let after = db.turn_window(AGENT, "after", Some(old_head.seq), Some(&old_head.epoch), 1)?;
        assert!(!after.stale && !after.gap);
        assert_eq!(seqs(&after), [3]);
        let tail = db.turn_window(AGENT, "tail", None, None, 1)?;
        assert_eq!(seqs(&tail), [3, 4]);
        Ok(())
    }

    #[test]
    fn explicitly_refuses_row_and_byte_budget_overflows() -> Result<()> {
        let (_temp, mut db) = fixture()?;
        add(&mut db, [("user_message", json!({"text":"Long turn"}))])?;
        db.0.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?2)
             INSERT INTO timeline(agent_id,seq,kind,data) SELECT ?1,i+1,'native','{}' FROM n",
            params![AGENT, MAX_ROWS as i64],
        )?;
        assert_eq!(
            db.turn_window(AGENT, "tail", None, None, 1)
                .err()
                .unwrap()
                .to_string(),
            ROW_LIMIT
        );
        db.0.execute("DELETE FROM timeline WHERE agent_id=?1 AND seq>1", [AGENT])?;
        db.0.execute(
            "INSERT INTO timeline(agent_id,seq,kind,data)
             VALUES (?1,2,'assistant_message',json_object('text',printf('%.*c',?2,'x')))",
            params![AGENT, MAX_BYTES as i64],
        )?;
        assert_eq!(
            db.turn_window(AGENT, "tail", None, None, 1)
                .err()
                .unwrap()
                .to_string(),
            BYTE_LIMIT
        );
        Ok(())
    }
}
