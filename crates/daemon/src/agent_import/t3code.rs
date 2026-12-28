//! Read-only T3 Code transcript import.
//!
//! T3 Code stores its durable history in a SQLite projection database. We read
//! only the projection tables and turn the transcript into the same bounded
//! saved-turn shape used by native Codex/OpenCode imports. No T3 process is
//! started and the source database is never modified.

use anyhow::{Context, Result, ensure};
use pilsner_storage::SavedCodexTurn;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::path::{Path, PathBuf};

const MAX_TURNS: usize = 512;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;

fn database_path(source: &Path) -> Result<PathBuf> {
    let source = source.canonicalize().context("locate T3 Code source")?;
    if source.is_file() {
        return Ok(source);
    }
    ensure!(
        source.is_dir(),
        "T3 Code source must be a directory or SQLite file"
    );
    for candidate in [
        source.join("userdata/statev2.sqlite"),
        source.join("userdata/state.sqlite"),
        source.join("statev2.sqlite"),
        source.join("state.sqlite"),
    ] {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("Could not find T3 Code userdata/statev2.sqlite")
}

fn has_table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1",
            [name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn text_from_value(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
        Value::Array(values) => {
            let parts: Vec<_> = values.iter().filter_map(text_from_value).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        Value::Object(map) => {
            for key in [
                "text", "content", "message", "summary", "body", "input", "output",
            ] {
                if let Some(text) = map.get(key).and_then(text_from_value) {
                    return Some(text);
                }
            }
            map.values().find_map(text_from_value)
        }
        _ => None,
    }
}

fn payload_text(raw: &str) -> Result<String> {
    let value: Value = serde_json::from_str(raw).context("invalid T3 Code payload JSON")?;
    let text = text_from_value(&value).unwrap_or_default();
    ensure!(
        text.len() <= MAX_TEXT_BYTES,
        "T3 Code message exceeds 64 KiB"
    );
    Ok(text)
}

fn finish_turns(
    messages: impl Iterator<Item = Result<(String, String)>>,
) -> Result<Vec<SavedCodexTurn>> {
    let mut turns = Vec::new();
    let mut prompt: Option<String> = None;
    let mut response = String::new();
    let mut total = 0usize;

    let mut flush = |prompt: &mut Option<String>, response: &mut String| -> Result<()> {
        let Some(prompt_text) = prompt.take() else {
            response.clear();
            return Ok(());
        };
        let prompt_text = prompt_text.trim().to_owned();
        let response_text = response.trim().to_owned();
        response.clear();
        if prompt_text.is_empty() {
            return Ok(());
        }
        total = total
            .saturating_add(prompt_text.len())
            .saturating_add(response_text.len());
        ensure!(total <= MAX_TOTAL_BYTES, "T3 Code transcript exceeds 2 MiB");
        turns.push(SavedCodexTurn {
            id: format!("t3code-turn-{}", turns.len() + 1),
            prompt: prompt_text,
            response: response_text,
            summaries: vec![],
        });
        ensure!(
            turns.len() <= MAX_TURNS,
            "T3 Code transcript has too many turns"
        );
        Ok(())
    };

    for message in messages {
        let (role, text) = message?;
        if role.eq_ignore_ascii_case("user") || role.eq_ignore_ascii_case("human") {
            flush(&mut prompt, &mut response)?;
            prompt = Some(text);
        } else if prompt.is_some() && !text.trim().is_empty() {
            if !response.is_empty() {
                response.push('\n');
            }
            response.push_str(&text);
        }
    }
    flush(&mut prompt, &mut response)?;
    ensure!(
        !turns.is_empty(),
        "T3 Code thread has no importable user messages"
    );
    Ok(turns)
}

/// Read one T3 Code thread by its durable thread ID.
pub async fn read_import(source: &Path, thread_id: &str) -> Result<(String, Vec<SavedCodexTurn>)> {
    let source = source.to_owned();
    let thread_id = thread_id.to_owned();
    tokio::task::spawn_blocking(move || read_import_sync(&source, &thread_id))
        .await
        .context("T3 Code import worker stopped")?
}

fn read_import_sync(source: &Path, thread_id: &str) -> Result<(String, Vec<SavedCodexTurn>)> {
    ensure!(
        !thread_id.is_empty() && thread_id.len() <= 256,
        "invalid T3 Code thread ID"
    );
    let path = database_path(source)?;
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .context("open T3 Code database read-only")?;

    if has_table(&db, "orchestration_v2_projection_threads")?
        && has_table(&db, "orchestration_v2_projection_messages")?
    {
        let title: String = db
            .query_row(
                "SELECT title FROM orchestration_v2_projection_threads WHERE thread_id=?1 AND deleted_at IS NULL",
                [thread_id],
                |row| row.get(0),
            )
            .optional()?
            .context("T3 Code thread was not found")?;
        let mut statement = db.prepare(
            "SELECT role,payload_json FROM orchestration_v2_projection_messages
             WHERE thread_id=?1 ORDER BY created_at,message_id",
        )?;
        let rows: Vec<(String, String)> = statement
            .query_map([thread_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        return Ok((
            title,
            finish_turns(
                rows.into_iter()
                    .map(|(role, payload)| Ok((role, payload_text(&payload)?))),
            )?,
        ));
    }

    ensure!(
        has_table(&db, "projection_threads")? && has_table(&db, "projection_thread_messages")?,
        "T3 Code database does not contain a supported thread projection"
    );
    let title: String = db
        .query_row(
            "SELECT title FROM projection_threads WHERE thread_id=?1 AND deleted_at IS NULL",
            [thread_id],
            |row| row.get(0),
        )
        .optional()?
        .context("T3 Code thread was not found")?;
    let mut statement = db.prepare(
        "SELECT role,text FROM projection_thread_messages
         WHERE thread_id=?1 ORDER BY created_at,message_id",
    )?;
    let rows = statement.query_map([thread_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    Ok((
        title,
        finish_turns(rows.map(|row| row.map_err(Into::into)))?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use tempfile::tempdir;

    #[tokio::test]
    async fn imports_v2_projection_without_writing_source() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("userdata/statev2.sqlite");
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE orchestration_v2_projection_threads(thread_id TEXT PRIMARY KEY, title TEXT, deleted_at TEXT);
             CREATE TABLE orchestration_v2_projection_messages(message_id TEXT PRIMARY KEY, thread_id TEXT, role TEXT, created_at TEXT, payload_json TEXT);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES('thread-1','Imported thread',NULL)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_messages VALUES('m1','thread-1','user','1',?1)",
            params![r#"{"text":"hello"}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO orchestration_v2_projection_messages VALUES('m2','thread-1','assistant','2',?1)",
            params![r#"{"content":"world"}"#],
        )
        .unwrap();
        drop(db);

        let marker = std::fs::metadata(&db_path).unwrap().len();
        let (title, turns) = read_import(dir.path(), "thread-1").await.unwrap();
        assert_eq!(title, "Imported thread");
        assert_eq!(turns[0].prompt, "hello");
        assert_eq!(turns[0].response, "world");
        assert_eq!(std::fs::metadata(&db_path).unwrap().len(), marker);
    }
}
