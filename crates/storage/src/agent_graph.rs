use super::Store;
use anyhow::{Context, Result, ensure};
use pilsner_domain::agent_graph::AgentGraphMessage;
use rusqlite::{OptionalExtension, params};

impl Store {
    pub fn create_agent_graph_message(
        &mut self,
        message: &AgentGraphMessage,
    ) -> Result<(AgentGraphMessage, bool)> {
        message.validate()?;
        if let Some(existing) = self.agent_graph_message_by_key(&message.idempotency_key)? {
            ensure!(
                existing.workspace_id == message.workspace_id
                    && existing.run_id == message.run_id
                    && existing.sender_id == message.sender_id
                    && existing.recipient_id == message.recipient_id
                    && existing.body == message.body,
                "graph message key is bound to another message"
            );
            return Ok((existing, false));
        }
        self.0.execute("INSERT INTO agent_graph_messages(id,workspace_id,run_id,sender_id,recipient_id,body,idempotency_key,created_at,delivered_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)", params![message.id, message.workspace_id, message.run_id, message.sender_id, message.recipient_id, message.body, message.idempotency_key, message.created_at, message.delivered_at])?;
        Ok((message.clone(), true))
    }
    pub fn agent_graph_messages(
        &self,
        workspace_id: &str,
        run_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<AgentGraphMessage>> {
        let mut stmt = self.0.prepare("SELECT id,workspace_id,run_id,sender_id,recipient_id,body,idempotency_key,created_at,delivered_at FROM agent_graph_messages WHERE workspace_id=?1 AND (?2 IS NULL OR run_id=?2) ORDER BY created_at,id LIMIT ?3")?;
        let rows = stmt.query_map(
            params![workspace_id, run_id, limit.clamp(1, 500)],
            Self::message_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Convert a cursor only if its anchor exists in the authorized scope.
    pub fn agent_graph_cursor(
        &self,
        workspace_id: &str,
        run_id: Option<&str>,
        after: &str,
    ) -> Result<i64> {
        if after.is_empty() {
            return Ok(0);
        }
        let sequence = if let Some(sequence) = after.strip_prefix("g1:") {
            let value: i64 = sequence.parse().context("invalid graph cursor")?;
            ensure!(
                value > 0 && value.to_string() == sequence,
                "invalid graph cursor"
            );
            self.0.query_row(
                "SELECT sequence FROM agent_graph_order WHERE sequence=?3 AND workspace_id=?1 AND (?2 IS NULL OR run_id=?2)",
                params![workspace_id,run_id,value], |row| row.get(0),
            ).optional()?
        } else {
            let (created, id) = after
                .split_once('|')
                .context("invalid legacy graph cursor")?;
            self.0.query_row(
                "SELECT o.sequence FROM agent_graph_order o JOIN agent_graph_messages m ON m.id=o.message_id
                 WHERE o.workspace_id=?1 AND (?2 IS NULL OR o.run_id=?2) AND m.id=?4 AND m.created_at=?3",
                params![workspace_id,run_id,created,id], |row| row.get(0),
            ).optional()?
        };
        sequence.context("graph cursor is not available in this scope")
    }

    pub fn agent_graph_messages_after(
        &self,
        workspace_id: &str,
        run_id: Option<&str>,
        after: i64,
        limit: u32,
    ) -> Result<Vec<(i64, AgentGraphMessage)>> {
        let mut stmt = self.0.prepare_cached(
            "SELECT m.id,m.workspace_id,m.run_id,m.sender_id,m.recipient_id,m.body,m.idempotency_key,m.created_at,m.delivered_at,o.sequence
             FROM agent_graph_order o JOIN agent_graph_messages m ON m.id=o.message_id
             WHERE o.workspace_id=?1 AND (?2 IS NULL OR o.run_id=?2) AND o.sequence>?3 ORDER BY o.sequence LIMIT ?4"
        )?;
        let rows = stmt.query_map(
            params![workspace_id, run_id, after, limit.clamp(1, 500)],
            |row| Ok((row.get(9)?, Self::message_row(row)?)),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn mark_agent_graph_message_delivered(
        &mut self,
        id: &str,
        at: &str,
    ) -> Result<AgentGraphMessage> {
        self.0.execute(
            "UPDATE agent_graph_messages SET delivered_at=COALESCE(delivered_at,?1) WHERE id=?2",
            params![at, id],
        )?;
        self.0.query_row("SELECT id,workspace_id,run_id,sender_id,recipient_id,body,idempotency_key,created_at,delivered_at FROM agent_graph_messages WHERE id=?1", [id], Self::message_row).context("graph message not found")
    }
    fn agent_graph_message_by_key(&self, key: &str) -> Result<Option<AgentGraphMessage>> {
        self.0.query_row("SELECT id,workspace_id,run_id,sender_id,recipient_id,body,idempotency_key,created_at,delivered_at FROM agent_graph_messages WHERE idempotency_key=?1", [key], Self::message_row).optional().map_err(Into::into)
    }
    fn message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentGraphMessage> {
        Ok(AgentGraphMessage {
            id: row.get(0)?,
            workspace_id: row.get(1)?,
            run_id: row.get(2)?,
            sender_id: row.get(3)?,
            recipient_id: row.get(4)?,
            body: row.get(5)?,
            idempotency_key: row.get(6)?,
            created_at: row.get(7)?,
            delivered_at: row.get(8)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::Workspace;

    fn workspace(store: &mut Store, name: &str) -> Result<String> {
        let project = store.register("/tmp/graph-migration-fixture", "Graph", false)?;
        Ok(store
            .create_workspace(
                name,
                Workspace {
                    id: name.into(),
                    project_id: project.id,
                    name: name.into(),
                    cwd: project.root,
                    kind: "local".into(),
                    archived: false,
                    background: false,
                },
            )?
            .id)
    }

    fn fixture(id: &str, workspace: &str, run: &str, at: &str) -> AgentGraphMessage {
        AgentGraphMessage {
            id: id.into(),
            workspace_id: workspace.into(),
            run_id: Some(run.into()),
            sender_id: "sender".into(),
            recipient_id: "recipient".into(),
            body: "fixture".into(),
            idempotency_key: id.into(),
            created_at: at.into(),
            delivered_at: None,
        }
    }

    #[test]
    fn migration_backfills_legacy_order_and_rejects_foreign_cursors_and_conflicts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("host.db");
        super::super::schema::host_at_version(&db, 48)?;
        let first;
        let other;
        {
            let mut store = Store(rusqlite::Connection::open(&db)?);
            first = workspace(&mut store, "first")?;
            other = workspace(&mut store, "other")?;
            store.create_agent_graph_message(&fixture("z", &first, "run", "2026-01-01"))?;
            store.create_agent_graph_message(&fixture("a", &first, "run", "2026-01-01"))?;
            store.create_agent_graph_message(&fixture("outside", &other, "run", "2025-01-01"))?;
        }
        let mut store = Store::open(&db)?;
        let anchor = store.agent_graph_cursor(&first, Some("run"), "2026-01-01|a")?;
        assert_eq!(
            store.agent_graph_messages_after(&first, Some("run"), anchor, 10)?[0]
                .1
                .id,
            "z"
        );
        let late = fixture("late", &first, "run", "2020-01-01");
        assert!(store.create_agent_graph_message(&late)?.1);
        assert!(!store.create_agent_graph_message(&late)?.1);
        let rows = store.agent_graph_messages_after(&first, Some("run"), anchor, 10)?;
        assert_eq!(
            rows.iter().map(|row| row.1.id.as_str()).collect::<Vec<_>>(),
            ["z", "late"]
        );
        let cursor = format!("g1:{}", rows[1].0);
        assert_eq!(
            store.agent_graph_cursor(&first, Some("run"), &cursor)?,
            rows[1].0
        );
        assert!(
            store
                .agent_graph_cursor(&other, Some("run"), &cursor)
                .is_err()
        );
        assert!(
            store
                .agent_graph_cursor(&first, Some("wrong"), &cursor)
                .is_err()
        );
        assert!(
            store
                .create_agent_graph_message(&AgentGraphMessage {
                    run_id: Some("wrong".into()),
                    ..late
                })
                .is_err()
        );
        let backup = std::fs::read_dir(temp.path().join("backups"))?
            .next()
            .unwrap()?
            .path();
        let previous = rusqlite::Connection::open(backup)?;
        assert_eq!(
            previous.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
            48
        );
        assert_eq!(
            previous.query_row("SELECT count(*) FROM agent_graph_messages", [], |row| row
                .get::<_, i64>(
                0
            ))?,
            3
        );
        Ok(())
    }

    #[test]
    fn failed_order_migration_rolls_back_catalog_and_reader_version() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("host.db");
        super::super::schema::host_at_version(&db, 48)?;
        {
            let store = rusqlite::Connection::open(&db)?;
            store.execute("CREATE TABLE agent_graph_order_run(existing TEXT)", [])?;
        }
        assert!(Store::open(&db).is_err());
        let store = rusqlite::Connection::open(&db)?;
        assert_eq!(
            store.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
            48
        );
        assert_eq!(
            store.query_row("SELECT min_reader FROM host", [], |row| row
                .get::<_, i64>(0))?,
            48
        );
        assert!(
            !store
                .prepare("SELECT 1 FROM sqlite_schema WHERE name='agent_graph_order'")?
                .exists([])?
        );
        Ok(())
    }
}
