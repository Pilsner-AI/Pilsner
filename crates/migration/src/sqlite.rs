use crate::MigrationReport;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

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
        let (record, mut replaced) =
            js_json(&raw).map_err(|_| anyhow::anyhow!("invalid JSON in Paseo timeline row"))?;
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
                let (content, text_replaced) = js_string(&joined)?;
                replaced |= text_replaced;
                payload["text"] = json!(content);
            }
        }
        payload["paseo"] = json!({
            "seqEnd": seq_end, "provider": record["provider"], "turnId": record["turnId"]
        });
        insert.execute(params![agent, seq, kind, payload.to_string(), timestamp])?;
        lossy += usize::from(replaced);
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
    let mut recipients = db.prepare(
        "SELECT recipient_id,next_seq FROM agent_message_queue_recipients ORDER BY recipient_id",
    )?;
    let mut positions = recipients.query([])?;
    while let Some(row) = positions.next()? {
        out.execute(
            "INSERT INTO paseo_import_queue_recipients VALUES (?1,?2)",
            params![row.get::<_, String>(0)?, row.get::<_, i64>(1)?],
        )?;
    }
    // Reserve all original IDs before allocating replacements, including an
    // original ID that sorts after a generated one. Use SQLite's disk-backed
    // temporary table so payloads and the ID set do not accumulate in RAM.
    out.execute_batch(
        "CREATE TEMP TABLE reserved_queue_ids (
             id TEXT PRIMARY KEY NOT NULL, recipient_id TEXT NOT NULL, seq INTEGER NOT NULL
         ) WITHOUT ROWID",
    )?;
    let mut agent_exists = out.prepare_cached("SELECT 1 FROM agents WHERE id=?1")?;
    let mut reserve =
        out.prepare("INSERT INTO reserved_queue_ids VALUES (?1,?2,?3) ON CONFLICT(id) DO NOTHING")?;
    {
        let mut ids = db.prepare(
            "SELECT recipient_id,id_json,seq FROM agent_message_queue_items ORDER BY recipient_id,seq",
        )?;
        let mut rows = ids.query([])?;
        while let Some(row) = rows.next()? {
            let agent: String = row.get(0)?;
            if agent_exists.exists([&agent])? {
                let (id, lossy) = js_string(row.get_ref(1)?.as_str()?)?;
                if !lossy {
                    reserve.execute(params![id, agent, row.get::<_, i64>(2)?])?;
                }
            }
        }
    }

    let mut owns_id =
        out.prepare("SELECT 1 FROM reserved_queue_ids WHERE id=?1 AND recipient_id=?2 AND seq=?3")?;
    let mut insert_queue = out.prepare(
        "INSERT INTO queue(id,agent_id,prompt,held,dispatch) VALUES (?1,?2,?3,1,'imported')",
    )?;
    let mut insert_metadata = out.prepare(
        "INSERT INTO paseo_import_queue_metadata VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
    )?;
    let mut query = db.prepare(
        "SELECT recipient_id,id_json,seq,enqueued_at,text_json,state,attachments_json,source_json,
         session_mode_json,provider_switch_json,unarchive,clear_pending_permissions,urgency,
         held,dispatch_attempted_at,fingerprint_json
         FROM agent_message_queue_items ORDER BY recipient_id,seq",
    )?;
    let mut rows = query.query([])?;
    let mut duplicate = 0usize;
    let mut lossy = 0usize;
    while let Some(row) = rows.next()? {
        let agent = row.get_ref(0)?.as_str()?;
        let id_json = row.get_ref(1)?.as_str()?;
        let (id, id_lossy) = js_string(id_json)?;
        let seq: i64 = row.get(2)?;
        let text_json = row.get_ref(4)?.as_str()?;
        let (text, text_lossy) = js_string(text_json)?;
        let state = row.get_ref(5)?.as_str()?;
        lossy += usize::from(id_lossy || text_lossy);

        let queue_id = if agent_exists.exists([agent])? {
            let id = if !id_lossy && owns_id.exists(params![id, agent, seq])? {
                id
            } else {
                duplicate += 1;
                let mut hash = Sha256::new();
                hash.update(agent.as_bytes());
                hash.update(seq.to_be_bytes());
                hash.update(id_json.as_bytes());
                let base = format!(
                    "msg_paseo_{}",
                    base16ct::lower::encode_string(&hash.finalize()[..16])
                );
                let mut id = base.clone();
                let mut n = 0;
                while reserve.execute(params![id, agent, seq])? == 0 {
                    n += 1;
                    id = format!("{base}_{n}");
                }
                id
            };
            insert_queue.execute(params![id, agent, text])?;
            report.queued_held += 1;
            report.dispatching_held += usize::from(state == "dispatching");
            Some(id)
        } else {
            report.queue_orphans_held += 1;
            None
        };
        insert_metadata.execute(params![
            queue_id,
            agent,
            id_json,
            seq,
            row.get::<_, String>(3)?,
            state,
            text_json,
            row.get::<_, String>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, Option<String>>(9)?,
            row.get::<_, bool>(10)?,
            row.get::<_, bool>(11)?,
            row.get::<_, Option<String>>(12)?,
            row.get::<_, bool>(13)?,
            row.get::<_, Option<String>>(14)?,
            row.get::<_, Option<String>>(15)?,
        ])?;
    }
    if report.queue_orphans_held != 0 {
        report.warnings.push(format!(
            "Preserved {} queued prompts for absent agents as inert rows",
            report.queue_orphans_held
        ));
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

fn js_json(raw: &str) -> Result<(Value, bool)> {
    if let Ok(value) = serde_json::from_str(raw) {
        return Ok((value, false));
    }
    // JSON.stringify can emit lone surrogate escapes inside a timeline row,
    // for example in a user message. Repair only affected string tokens and
    // use serde_json to validate the resulting document's structure.
    let mut bytes = raw.bytes().enumerate();
    let mut repaired = String::new();
    let mut copied = 0;
    while let Some((start, b)) = bytes.next() {
        if b != b'"' {
            continue;
        }
        let end = loop {
            match bytes.next() {
                Some((end, b'"')) => break end + 1,
                Some((_, b'\\')) => {
                    bytes.next().context("incomplete Paseo JSON escape")?;
                }
                Some(_) => (),
                None => anyhow::bail!("unterminated Paseo JSON string"),
            }
        };
        let (text, replaced) = js_string(&raw[start..end])?;
        if replaced {
            repaired.push_str(&raw[copied..start]);
            repaired.push_str(&serde_json::to_string(&text)?);
            copied = end;
        }
    }
    ensure!(copied != 0, "invalid Paseo JSON");
    repaired.push_str(&raw[copied..]);
    Ok((serde_json::from_str(&repaired)?, true))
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
                    ensure!(
                        hex.len() == 4 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
                        "invalid Paseo JSON unicode escape"
                    );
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
