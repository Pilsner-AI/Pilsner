//! Read-only import of portable JSON and JSONL transcripts.
//!
//! Several coding harnesses expose their history as JSONL but use different
//! envelope names. This adapter intentionally accepts only role/content text,
//! keeps strict size limits, and never executes a provider or writes the source.

use anyhow::{Context, Result, ensure};
use pilsner_storage::SavedCodexTurn;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ROWS: usize = 4096;
const MAX_TURNS: usize = 512;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;

fn source_file(source: &Path, session_id: &str) -> Result<PathBuf> {
    let source = source.canonicalize().context("locate transcript source")?;
    if source.is_file() {
        return Ok(source);
    }
    ensure!(
        source.is_dir(),
        "transcript source must be a file or directory"
    );

    // Prefer an explicitly named export before considering a small set of
    // conventional transcript directories. We do not recursively scan a home.
    let names = [
        format!("{session_id}.jsonl"),
        format!("{session_id}.ndjson"),
        format!("{session_id}.json"),
        "transcript.jsonl".into(),
        "transcript.json".into(),
        "history.jsonl".into(),
        "history.json".into(),
        "export.jsonl".into(),
        "export.json".into(),
    ];
    for directory in [
        source.clone(),
        source.join("sessions"),
        source.join("transcripts"),
        source.join("history"),
    ] {
        for name in &names {
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Ok(candidate.canonicalize()?);
            }
        }
    }
    anyhow::bail!("could not find a JSON or JSONL transcript in the source directory")
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(value) if !value.trim().is_empty() => Some(value.clone()),
        Value::Array(values) => {
            let parts: Vec<_> = values.iter().filter_map(text).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        Value::Object(map) => {
            for key in [
                "text", "content", "body", "message", "output", "response", "input",
            ] {
                if let Some(value) = map.get(key).and_then(text) {
                    return Some(value);
                }
            }
            None
        }
        _ => None,
    }
}

fn role(row: &Value) -> Option<&str> {
    row.get("role")
        .or_else(|| row.get("author").and_then(|value| value.get("role")))
        .or_else(|| row.get("message").and_then(|value| value.get("role")))
        .or_else(|| row.get("sender"))
        .or_else(|| row.get("type"))
        .and_then(Value::as_str)
}

fn rows(raw: &[u8]) -> Result<Vec<Value>> {
    let trimmed = raw
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map_or(raw, |index| &raw[index..]);
    if trimmed.starts_with(b"[") {
        let values: Vec<Value> = serde_json::from_slice(raw).context("invalid transcript JSON")?;
        ensure!(values.len() <= MAX_ROWS, "transcript has too many entries");
        return Ok(values);
    }
    if trimmed.starts_with(b"{")
        && let Ok(object) = serde_json::from_slice::<Value>(raw)
    {
        for key in ["messages", "transcript", "entries", "turns"] {
            if let Some(values) = object.get(key).and_then(Value::as_array) {
                ensure!(values.len() <= MAX_ROWS, "transcript has too many entries");
                let mut values = values.clone();
                for row in &mut values {
                    let Some(row) = row.as_object_mut() else {
                        continue;
                    };
                    for metadata in [
                        "sessionId",
                        "session_id",
                        "threadId",
                        "thread_id",
                        "conversationId",
                        "conversation_id",
                        "title",
                        "name",
                    ] {
                        if !row.contains_key(metadata)
                            && let Some(value) = object.get(metadata)
                        {
                            row.insert(metadata.into(), value.clone());
                        }
                    }
                }
                return Ok(values);
            }
        }
        return Ok(vec![object]);
    }
    let mut values = Vec::new();
    for line in raw.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        ensure!(values.len() < MAX_ROWS, "transcript has too many entries");
        values.push(serde_json::from_slice(line).context("invalid transcript JSONL entry")?);
    }
    Ok(values)
}

fn parse(raw: &[u8], session_id: &str) -> Result<(String, Vec<SavedCodexTurn>)> {
    let values = rows(raw)?;
    let mut title = None;
    let mut turns = Vec::new();
    let mut prompt = None;
    let mut response = String::new();
    let mut total = 0usize;
    let mut seen_session = false;

    let mut flush = |prompt: &mut Option<String>, response: &mut String| -> Result<()> {
        let Some(prompt_text) = prompt.take() else {
            response.clear();
            return Ok(());
        };
        let prompt_text = prompt_text.trim().to_owned();
        let response_text = response.trim().to_owned();
        response.clear();
        ensure!(
            !prompt_text.is_empty() && !response_text.is_empty(),
            "transcript contains an incomplete exchange"
        );
        ensure!(
            prompt_text.len() <= MAX_TEXT_BYTES && response_text.len() <= MAX_TEXT_BYTES,
            "transcript message exceeds 64 KiB"
        );
        total = total
            .saturating_add(prompt_text.len())
            .saturating_add(response_text.len());
        ensure!(total <= MAX_TOTAL_BYTES, "transcript exceeds 2 MiB");
        ensure!(turns.len() < MAX_TURNS, "transcript has too many exchanges");
        turns.push(SavedCodexTurn {
            id: format!("transcript-turn-{}", turns.len() + 1),
            prompt: prompt_text,
            response: response_text,
            summaries: vec![],
        });
        Ok(())
    };

    for row in &values {
        if title.is_none() {
            title = row
                .get("title")
                .or_else(|| row.get("name"))
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        for key in [
            "sessionId",
            "session_id",
            "threadId",
            "thread_id",
            "conversationId",
            "conversation_id",
        ] {
            if let Some(value) = row.get(key).and_then(Value::as_str) {
                seen_session = true;
                ensure!(
                    value == session_id,
                    "transcript belongs to a different session"
                );
            }
        }
        let Some(kind) = role(row).map(|value| value.to_ascii_lowercase()) else {
            continue;
        };
        let Some(value) = row.get("message").and_then(text).or_else(|| text(row)) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match kind.as_str() {
            "user" | "human" | "prompt" | "request" => {
                flush(&mut prompt, &mut response)?;
                prompt = Some(value.to_owned());
            }
            "assistant" | "ai" | "model" | "response" if prompt.is_some() => {
                if !response.is_empty() {
                    response.push('\n');
                }
                response.push_str(value);
            }
            _ => {}
        }
    }
    flush(&mut prompt, &mut response)?;
    ensure!(
        !seen_session || !turns.is_empty(),
        "transcript session has no importable messages"
    );
    ensure!(
        !turns.is_empty(),
        "transcript has no complete user and assistant exchanges"
    );
    let title = title.unwrap_or_else(|| turns[0].prompt.clone());
    Ok((
        title
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect(),
        turns,
    ))
}

/// Read a portable transcript without starting a provider or modifying it.
pub async fn read_import(source: &Path, session_id: &str) -> Result<(String, Vec<SavedCodexTurn>)> {
    let source = source.to_owned();
    let session_id = session_id.to_owned();
    tokio::task::spawn_blocking(move || {
        ensure!(
            !session_id.is_empty() && session_id.len() <= 256,
            "invalid session ID"
        );
        let path = source_file(&source, &session_id)?;
        let metadata = fs::symlink_metadata(&path).context("inspect transcript source")?;
        ensure!(
            metadata.is_file() && metadata.len() <= MAX_FILE_BYTES,
            "transcript source is not a bounded regular file"
        );
        let bytes = fs::read(&path).context("read transcript source")?;
        ensure!(
            bytes.len() as u64 <= MAX_FILE_BYTES,
            "transcript source exceeds 32 MiB"
        );
        parse(&bytes, &session_id)
    })
    .await
    .context("transcript import worker stopped")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn imports_portable_jsonl_without_writing_source() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let source = br#"{"sessionId":"s1","role":"user","content":"hello"}
{"sessionId":"s1","role":"assistant","content":"world"}
"#;
        fs::write(&path, source).unwrap();
        let (title, turns) = read_import(&path, "s1").await.unwrap();
        assert_eq!(title, "hello");
        assert_eq!(turns[0].prompt, "hello");
        assert_eq!(turns[0].response, "world");
        assert_eq!(fs::read(&path).unwrap(), source);
    }

    #[tokio::test]
    async fn checks_envelope_identity_for_json_message_exports() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("export.json");
        fs::write(
            &path,
            br#"{"sessionId":"s2","messages":[{"role":"user","content":"hello"},{"role":"assistant","content":"world"}]}"#,
        )
        .unwrap();
        assert!(read_import(&path, "s1").await.is_err());
        assert!(read_import(&path, "s2").await.is_ok());
    }
}
