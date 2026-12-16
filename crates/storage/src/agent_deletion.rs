//! Delete one inactive agent while leaving its request receipts intact.
use super::{
    Connection, Context, Digest, OptionalExtension, Result, Sha256, Store, ensure, params,
};
use rusqlite::TransactionBehavior;
use serde_json::json;

const KIND: &str = "agent_delete";
// Keep the canonical ID in resource_id, and retain its workspace for replay authorization.
const REMOVED: &str = "removed:";

impl Store {
    /// Resolve an exact ID or a unique literal ID prefix, including archived agents.
    /// A completed receipt takes precedence over the current directory on replay.
    pub fn resolve_agent_deletion(
        &self,
        key: &str,
        selector: &str,
    ) -> Result<(String, String, bool)> {
        validate(key, selector)?;
        let tx = self.0.unchecked_transaction()?;
        let result = resolve(&tx, key, selector)?;
        tx.commit()?;
        Ok(result)
    }

    /// Delete only the exact agent and workspace that the caller authorized.
    pub fn delete_idle_agent(
        &mut self,
        key: &str,
        selector: &str,
        id: &str,
        workspace_id: &str,
    ) -> Result<bool> {
        validate(key, selector)?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (current, workspace, replay) = resolve(&tx, key, selector)?;
        ensure!(
            current == id && workspace == workspace_id,
            "agent deletion target changed"
        );
        if replay {
            tx.commit()?;
            return Ok(false);
        }

        check_inactive(&tx, id)?;
        tx.execute("DELETE FROM timeline WHERE agent_id=?1", [id])?;
        tx.execute("DELETE FROM rewinds WHERE agent_id=?1", [id])?;

        // Imported snapshots can retain copies of old prompts after queue rows go away.
        for (table, delete) in [
            (
                "paseo_import_queue_metadata",
                "DELETE FROM paseo_import_queue_metadata WHERE recipient_id=?1",
            ),
            (
                "paseo_import_queue_recipients",
                "DELETE FROM paseo_import_queue_recipients WHERE recipient_id=?1",
            ),
        ] {
            if tx
                .prepare_cached("SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1")?
                .exists([table])?
            {
                tx.execute(delete, [id])?;
            }
        }
        let archived: bool = tx.query_row(
            "DELETE FROM agents WHERE id=?1 AND workspace_id=?2 RETURNING archived",
            params![id, workspace_id],
            |row| row.get(0),
        )?;
        if archived {
            tx.execute(
                "UPDATE workspaces SET agent_archive_revision=agent_archive_revision+1 WHERE id=?1",
                [workspace_id],
            )?;
        }
        tx.execute(
            "UPDATE host SET workspace_archive_revision=workspace_archive_revision+1
             WHERE EXISTS(SELECT 1 FROM workspaces WHERE id=?1 AND archived=1)",
            [workspace_id],
        )?;
        tx.execute(
            "INSERT INTO operations(kind,key,digest,resource_id,phase) VALUES (?1,?2,?3,?4,?5)",
            params![
                KIND,
                key,
                digest(selector, id, workspace_id)?,
                id,
                format!("{REMOVED}{workspace_id}")
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }
}

fn validate(key: &str, selector: &str) -> Result<()> {
    fn token(text: &str) -> bool {
        !text.is_empty()
            && text.len() <= 256
            && text.trim() == text
            && !text.chars().any(char::is_control)
    }
    ensure!(token(key), "invalid agent deletion key");
    ensure!(token(selector), "invalid agent deletion selector");
    Ok(())
}

fn digest(selector: &str, id: &str, workspace: &str) -> Result<Vec<u8>> {
    Ok(Sha256::digest(serde_json::to_vec(&json!([selector, id, workspace]))?).to_vec())
}

fn resolve(db: &Connection, key: &str, selector: &str) -> Result<(String, String, bool)> {
    if let Some((saved, id, phase)) = db
        .query_row(
            "SELECT digest,resource_id,phase FROM operations WHERE kind=?1 AND key=?2",
            params![KIND, key],
            |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?
    {
        let workspace = phase
            .strip_prefix(REMOVED)
            .filter(|id| !id.is_empty())
            .context("invalid agent deletion receipt")?;
        ensure!(
            saved == digest(selector, &id, workspace)?,
            "operation key already used for different input"
        );
        return Ok((id, workspace.into(), true));
    }

    let exact = db
        .query_row(
            "SELECT id,workspace_id,internal FROM agents WHERE id=?1",
            [selector],
            target,
        )
        .optional()?;
    let (id, workspace, internal) = if let Some(exact) = exact {
        exact
    } else {
        let mut query = db.prepare_cached(
            "SELECT id,workspace_id,internal FROM agents WHERE instr(id,?1)=1 LIMIT 2",
        )?;
        let mut matches = query.query([selector])?;
        let found = target(matches.next()?.context("agent not found")?)?;
        ensure!(matches.next()?.is_none(), "agent ID prefix is ambiguous");
        found
    };
    ensure!(!internal, "agent not found");
    Ok((id, workspace, false))
}

fn target(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, bool)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn check_inactive(db: &Connection, id: &str) -> Result<()> {
    let status: String =
        db.query_row("SELECT status FROM agents WHERE id=?1", [id], |r| r.get(0))?;
    ensure!(
        matches!(status.as_str(), "idle" | "closed" | "error"),
        "agent is active"
    );
    let exists = |sql: &str| -> Result<bool> { Ok(db.prepare_cached(sql)?.exists([id])?) };
    ensure!(
        !exists("SELECT 1 FROM queue WHERE agent_id=?1")?,
        "agent has queued work"
    );
    ensure!(
        !exists("SELECT 1 FROM agents WHERE parent_id=?1")?,
        "agent has child agents"
    );
    ensure!(
        !exists("SELECT 1 FROM rewinds WHERE agent_id=?1 AND status IN ('pending','unknown')")?,
        "agent has an unresolved rewind"
    );
    ensure!(
        !exists("SELECT 1 FROM scheduled_workspaces WHERE agent_id=?1")?
            && !exists("SELECT 1 FROM schedules WHERE CASE WHEN json_valid(config)
                THEN json_extract(config,'$.target.type')='agent' AND json_extract(config,'$.target.agentId')=?1 END")?,
        "agent is retained by a schedule"
    );
    ensure!(
        !exists("SELECT 1 FROM send_outcomes WHERE agent_id=?1 AND state IN ('queued','running')")?
            && !exists("SELECT 1 FROM run_output_turn WHERE agent_id=?1 AND end_seq IS NULL")?
            && !exists(
                "SELECT 1 FROM (
                SELECT kind FROM timeline WHERE agent_id=?1 AND retired_by IS NULL
                  AND kind IN ('completed','cancelled','failed','interrupted')
                ORDER BY seq DESC LIMIT 1
             ) WHERE kind='interrupted'"
            )?,
        "agent has work with an uncertain outcome"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
