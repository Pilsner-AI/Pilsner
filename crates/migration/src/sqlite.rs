use crate::MigrationReport;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};

pub fn import(root: &Path, out: &Transaction<'_>, report: &mut MigrationReport) -> Result<()> {
    let path = root.join("paseo.db");
    if !path.exists() {
        report
            .warnings
            .push("No paseo.db; no timelines or queued prompts were imported".into());
        return Ok(());
    }
    let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.pragma_update(None, "trusted_schema", false)?;
    let integrity: String = source.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    ensure!(integrity == "ok", "Paseo SQLite snapshot is damaged");
    ensure!(
        table_exists(&source, "schema_versions")?,
        "paseo.db does not have the Paseo schema_versions table"
    );
    if has_schema(&source, "timeline", 2, "timeline_rows")? {
        import_timeline(&source, out, report)?;
    }
    if has_schema(
        &source,
        "agent_message_queues",
        1,
        "agent_message_queue_items",
    )? {
        import_queue(&source, out, report)?;
    }
    Ok(())
}

fn has_schema(db: &Connection, module: &str, max: i64, table: &str) -> Result<bool> {
    let version: Option<(i64, i64)> = db
        .query_row(
            "SELECT version,min_reader_version FROM schema_versions WHERE module=?1",
            [module],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let exists = table_exists(db, table)?;
    ensure!(
        exists == version.is_some(),
        "inconsistent Paseo {module} schema"
    );
    if let Some((version, reader)) = version {
        ensure!(
            version > 0 && version <= max && reader <= max,
            "unsupported Paseo {module} schema revision; supported versions are 1 through {max}"
        );
    }
    Ok(exists)
}

fn table_exists(db: &Connection, table: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1")?
        .exists([table])?)
}

fn import_timeline(
    db: &Connection,
    out: &Transaction<'_>,
    report: &mut MigrationReport,
) -> Result<()> {
    let mut items = db.prepare(
        "SELECT s.agent_id, r.scope_id, r.seq_start, r.seq_end, r.item_type, r.row
         FROM timeline_rows r JOIN timeline_scopes s ON s.id=r.scope_id
         WHERE s.subagent_id IS NULL AND r.retired_by IS NULL
         ORDER BY s.agent_id, r.seq_start",
    )?;
    let mut text = db.prepare(
        "SELECT text_json FROM timeline_text WHERE scope_id=?1 AND seq_start=?2 ORDER BY seq",
    )?;
    let mut agent_exists = out.prepare_cached("SELECT 1 FROM agents WHERE id=?1")?;
    let mut insert = out.prepare_cached(
        "INSERT INTO timeline(agent_id,seq,kind,data,at) VALUES (?1,?2,?3,?4,?5)",
    )?;
    let mut missing = 0usize;
    let mut lossy = 0usize;
    let mut rows = items.query([])?;
    while let Some(row) = rows.next()? {
        let agent: String = row.get(0)?;
        if !agent_exists.exists([&agent])? {
            missing += 1;
            continue;
        }
        let scope: i64 = row.get(1)?;
        let seq: i64 = row.get(2)?;
        let seq_end: i64 = row.get(3)?;
        let kind: String = row.get(4)?;
        let raw: String = row.get(5)?;
        let record: Value = serde_json::from_str(&raw)
            .map_err(|_| anyhow::anyhow!("invalid JSON in Paseo timeline row"))?;
        let timestamp = record["timestamp"]
            .as_str()
            .context("Paseo timeline row has no timestamp")?;
        let mut payload = record["item"].clone();
        ensure!(
            payload["type"].as_str() == Some(kind.as_str()),
            "Paseo timeline row item type does not agree with the database"
        );
        if matches!(kind.as_str(), "assistant_message" | "reasoning") {
            // A JS stream chunk can end halfway through a surrogate pair.
            // Combine string bodies before decoding the resulting JSON string.
            let mut chunks = text.query(params![scope, seq])?;
            let mut joined = String::from("\"");
            let mut any = false;
            while let Some(chunk) = chunks.next()? {
                let raw: String = chunk.get(0)?;
                joined.push_str(json_string_body(&raw)?);
                any = true;
            }
            if any {
                joined.push('"');
                let (content, replaced) = js_string(&joined)?;
                lossy += usize::from(replaced);
                payload["text"] = json!(content);
            }
        }
        payload["paseo"] = json!({
            "seqEnd": seq_end, "provider": record["provider"], "turnId": record["turnId"]
        });
        insert.execute(params![agent, seq, kind, payload.to_string(), timestamp])?;
        report.timeline_items += 1;
    }
    warn_count(
        report,
        missing,
        "timeline items whose agent record is absent",
    );
    if lossy != 0 {
        report.warnings.push(format!(
            "Replaced unpaired UTF-16 surrogates in {lossy} timeline items"
        ));
    }
    Ok(())
}

fn import_queue(
    db: &Connection,
    out: &Transaction<'_>,
    report: &mut MigrationReport,
) -> Result<()> {
    let mut query = db.prepare(
        "SELECT recipient_id,id_json,seq,enqueued_at,text_json,state,
                attachments_json,source_json,session_mode_json,provider_switch_json,urgency,
                dispatch_attempted_at
         FROM agent_message_queue_items ORDER BY recipient_id,seq",
    )?;
    let mut rows = query.query([])?;
    let mut agent_exists = out.prepare_cached("SELECT 1 FROM agents WHERE id=?1")?;
    let mut existing = HashSet::new();
    let mut queue = Vec::new();
    let mut missing = 0usize;
    let mut unsupported = 0usize;
    let mut duplicate = 0usize;
    let mut lossy = 0usize;
    while let Some(row) = rows.next()? {
        let agent: String = row.get(0)?;
        if !agent_exists.exists([&agent])? {
            missing += 1;
            continue;
        }
        let id_json: String = row.get(1)?;
        let (id, id_lossy) = js_string(&id_json)?;
        let seq: i64 = row.get(2)?;
        let enqueued_at: String = row.get(3)?;
        let text_json: String = row.get(4)?;
        let (text, text_lossy) = js_string(&text_json)?;
        let state: String = row.get(5)?;
        let attachments: String = row.get(6)?;
        if attachments != "[]"
            || (7..=11).any(|col| {
                row.get::<_, Option<String>>(col)
                    .map_or(true, |field| field.is_some())
            })
        {
            unsupported += 1;
        }
        let can_keep = !id_lossy && existing.insert(id.clone());
        lossy += usize::from(id_lossy || text_lossy);
        queue.push((
            agent,
            id_json,
            id,
            can_keep,
            seq,
            enqueued_at,
            text_json,
            text,
            state,
        ));
    }
    for (agent, original_id, mut id, keep, seq, at, text_json, text, state) in queue {
        if !keep {
            duplicate += 1;
            // Source permits the same ID in different agents. Keep the
            // original in metadata and reserve every representable original
            // before minting any collision IDs.
            let mut hash = Sha256::new();
            hash.update(agent.as_bytes());
            hash.update(seq.to_be_bytes());
            hash.update(original_id.as_bytes());
            let base = format!("msg_paseo_{:.32x}", hash.finalize());
            id = base.clone();
            let mut n = 0;
            while !existing.insert(id.clone()) {
                n += 1;
                id = format!("{base}_{n}");
            }
        }
        out.execute(
            "INSERT INTO queue(id,agent_id,prompt,held,dispatch) VALUES (?1,?2,?3,1,'imported')",
            params![id, agent, text],
        )?;
        out.execute(
            "INSERT INTO paseo_import_queue_metadata VALUES (?1,?2,?3,?4,?5,?6)",
            params![id, original_id, seq, at, state, text_json],
        )?;
        report.queued_held += 1;
        report.dispatching_held += usize::from(state == "dispatching");
    }
    warn_count(
        report,
        missing,
        "queued prompts whose agent record is absent",
    );
    if unsupported != 0 {
        report.warnings.push(format!("{unsupported} held prompts had attachments, routing/delivery metadata, or provider overrides that Pilsner does not import"));
    }
    if duplicate != 0 {
        report.warnings.push(format!("Assigned {duplicate} replacement queue IDs for duplicate or unrepresentable IDs; original IDs are in import metadata"));
    }
    if lossy != 0 {
        report.warnings.push(format!(
            "Preserved raw JSON for {lossy} queued prompts with unpaired UTF-16 surrogates"
        ));
    }
    Ok(())
}

fn warn_count(report: &mut MigrationReport, count: usize, message: &str) {
    if count != 0 {
        report.warnings.push(format!("Skipped {count} {message}"));
    }
}

fn json_string_body(value: &str) -> Result<&str> {
    value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .context("expected a JSON string in Paseo database")
}

/// SQLite preserves JSON escape bytes even when the JS string was not valid
/// Unicode. Decode the string locally without discarding the source record.
fn js_string(value: &str) -> Result<(String, bool)> {
    if let Ok(text) = serde_json::from_str::<String>(value) {
        return Ok((text, false));
    }
    let body = json_string_body(value)?;
    let mut units = Vec::new();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next().context("incomplete Paseo JSON escape")? {
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    ensure!(hex.len() == 4, "incomplete Paseo JSON unicode escape");
                    units.push(
                        u16::from_str_radix(&hex, 16)
                            .context("invalid Paseo JSON unicode escape")?,
                    );
                }
                escaped @ ('"' | '\\' | '/') => units.push(escaped as u16),
                'b' => units.push(8),
                'f' => units.push(12),
                'n' => units.push(10),
                'r' => units.push(13),
                't' => units.push(9),
                _ => anyhow::bail!("invalid Paseo JSON escape"),
            },
            '"' | '\u{0}'..='\u{1f}' => anyhow::bail!("invalid Paseo JSON string"),
            ch => units.extend_from_slice(ch.encode_utf16(&mut [0; 2])),
        }
    }
    match String::from_utf16(&units) {
        Ok(text) => Ok((text, false)),
        Err(_) => Ok((String::from_utf16_lossy(&units), true)),
    }
}
