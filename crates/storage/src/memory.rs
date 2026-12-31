//! Workspace-local memory with FTS search and explicit promotion.

use super::Store;
use anyhow::{Context, Result, ensure};
use pilsner_domain::memory::{
    MEMORY_EXPORT_MAX_BYTES, MEMORY_EXPORT_MAX_RECORDS, MEMORY_RETENTION_MAX_RECORDS,
    MemoryExportScope, MemoryRecord, MemoryRetentionBatch, MemoryRetentionEntry, MemoryScope,
    MemorySearchHit, SharedMemoryHit, redact_secrets,
};
use rusqlite::{Connection, TransactionBehavior, params};

impl Store {
    pub fn create_memory(&mut self, record: &MemoryRecord) -> Result<MemoryRecord> {
        record.validate()?;
        ensure!(
            record.scope != MemoryScope::Shared && record.promoted_at.is_none(),
            "new memory must be local; use explicit promotion"
        );
        ensure!(
            record.scope != MemoryScope::Workspace || record.scope_id == record.workspace_id,
            "invalid workspace memory scope ID"
        );
        let mut stored = record.clone();
        stored.title = redact_secrets(&stored.title);
        stored.body = redact_secrets(&stored.body);
        for citation in &mut stored.citations {
            citation.locator = redact_secrets(&citation.locator);
        }
        self.0.execute("INSERT INTO memory_records(id,workspace_id,scope,scope_id,title,body,source_session_id,source_artifact_id,revision,created_at,updated_at,promoted_at,citations_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)", params![stored.id, stored.workspace_id, serde_json::to_string(&stored.scope)?.trim_matches('"'), stored.scope_id, stored.title, stored.body, stored.source_session_id, stored.source_artifact_id, stored.revision, stored.created_at, stored.updated_at, stored.promoted_at, serde_json::to_string(&stored.citations)?])?;
        Ok(stored)
    }

    pub fn memory(&self, id: &str) -> Result<MemoryRecord> {
        self.0.query_row("SELECT id,workspace_id,scope,scope_id,title,body,source_session_id,source_artifact_id,revision,created_at,updated_at,promoted_at,citations_json FROM memory_records WHERE id=?1", [id], Self::memory_row).context("memory not found")
    }

    pub fn search_memory(
        &self,
        workspace_id: &str,
        query: &str,
        limit: u32,
        shared_only: bool,
    ) -> Result<Vec<MemorySearchHit>> {
        ensure!(
            !query.trim().is_empty() && query.len() <= 512,
            "invalid memory query"
        );
        let limit = limit.clamp(1, 100);
        let mut stmt = self.0.prepare("SELECT m.id,m.workspace_id,m.scope,m.scope_id,m.title,m.body,m.source_session_id,m.source_artifact_id,m.revision,m.created_at,m.updated_at,m.promoted_at,m.citations_json, CASE WHEN ?4 THEN 0.0 ELSE bm25(memory_fts) END AS score, snippet(memory_fts,1,'','', '...', 12) FROM memory_fts JOIN memory_records m ON m.rowid=memory_fts.rowid WHERE m.workspace_id=?1 AND memory_fts MATCH ?2 AND (NOT ?4 OR m.scope='shared') ORDER BY score,m.id LIMIT ?3")?;
        let rows = stmt.query_map(params![workspace_id, query, limit, shared_only], |row| {
            let scope: String = row.get(2)?;
            Ok(MemorySearchHit {
                record: MemoryRecord {
                    id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    scope: serde_json::from_value(serde_json::Value::String(scope))
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    scope_id: row.get(3)?,
                    title: row.get(4)?,
                    body: row.get(5)?,
                    source_session_id: row.get(6)?,
                    source_artifact_id: row.get(7)?,
                    revision: row.get(8)?,
                    created_at: row.get(9)?,
                    updated_at: row.get(10)?,
                    promoted_at: row.get(11)?,
                    citations: serde_json::from_str(&row.get::<_, String>(12)?)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                },
                rank: row.get(13)?,
                snippet: row.get(14)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn search_published_memory(
        &self,
        workspace_id: &str,
        query: &str,
        limit: u32,
    ) -> Result<Vec<SharedMemoryHit>> {
        ensure!(
            !query.trim().is_empty() && query.len() <= 256 && !query.contains('\0'),
            "invalid paired memory query"
        );
        // Rowid breaks timestamp ties in the index's forward order.
        let mut stmt = self.0.prepare_cached(
            "WITH recent AS MATERIALIZED (
                SELECT rowid AS tie, updated_at
                FROM memory_records INDEXED BY memory_workspace
                WHERE workspace_id=?1 AND scope='shared'
                ORDER BY updated_at DESC, rowid LIMIT 256
             )
             SELECT id, title, body FROM recent JOIN memory_records m ON m.rowid=recent.tie
             WHERE scope_id=?1 AND promoted_at IS NOT NULL
                AND length(CAST(title AS BLOB)) <= 256 AND length(CAST(body AS BLOB)) <= 65536
             ORDER BY recent.updated_at DESC, recent.tie",
        )?;
        let query = query.trim().to_ascii_lowercase();
        let limit = limit.clamp(1, 20) as usize;
        let mut rows = stmt.query([workspace_id])?;
        let mut hits = Vec::new();
        while let Some(row) = rows.next()? {
            let title = redact_secrets(row.get_ref(1)?.as_str()?);
            let body = redact_secrets(row.get_ref(2)?.as_str()?);
            let found = body.to_ascii_lowercase().find(&query);
            if found.is_none() && !title.to_ascii_lowercase().contains(&query) {
                continue;
            }
            let start = found
                .and_then(|offset| body[..offset].char_indices().rev().nth(79))
                .map_or(0, |(index, _)| index);
            hits.push(SharedMemoryHit {
                id: row.get(0)?,
                title: title[..title.floor_char_boundary(256)].to_owned(),
                excerpt: body[start..].chars().take(240).collect(),
            });
            if hits.len() == limit {
                break;
            }
        }
        Ok(hits)
    }

    /// A paired export is a single protected frame. Keep private provenance
    /// out of the query and refuse an oversized snapshot instead of truncating.
    pub fn export_published_memory(&self, workspace: &str) -> Result<Vec<serde_json::Value>> {
        let mut stmt = self.0.prepare_cached(
            "SELECT id,title,body,revision,created_at,updated_at,promoted_at
             FROM memory_records WHERE workspace_id=?1 AND scope='shared'
               AND scope_id=?1 AND promoted_at IS NOT NULL
             ORDER BY updated_at,id LIMIT 257",
        )?;
        let mut rows = stmt.query([workspace])?;
        let mut records = Vec::new();
        let mut size = 2;
        while let Some(row) = rows.next()? {
            ensure!(
                records.len() < 256,
                "paired memory export exceeds 256 notes"
            );
            let title = row.get_ref(1)?.as_str()?;
            let body = row.get_ref(2)?.as_str()?;
            let promoted = row.get_ref(6)?.as_str()?;
            ensure!(
                title.len() <= 256 && body.len() <= 65536 && !promoted.is_empty(),
                "invalid published memory"
            );
            let record = serde_json::json!({
                "id":row.get_ref(0)?.as_str()?, "workspaceId":workspace, "scope":"shared",
                "scopeId":workspace, "title":redact_secrets(title), "body":redact_secrets(body),
                "revision":row.get::<_,i64>(3)?, "createdAt":row.get_ref(4)?.as_str()?,
                "updatedAt":row.get_ref(5)?.as_str()?, "promotedAt":promoted,
            });
            size += serde_json::to_vec(&record)?.len() + usize::from(!records.is_empty());
            ensure!(size <= 48 * 1024, "paired memory export exceeds 48 KiB");
            records.push(record);
        }
        Ok(records)
    }

    pub fn audit_paired_memory_export(
        &self,
        workspace: &str,
        device: &str,
        membership: &str,
        revision: i64,
        at: &str,
    ) -> Result<()> {
        let changed = self.0.execute(
            "INSERT INTO collaboration_audit(id,workspace_id,actor_id,action,revision,at,subject_id)
             SELECT ?1,?2,?3,'memory.shared.export',
                (SELECT COALESCE(MAX(revision),0)+1 FROM collaboration_audit WHERE workspace_id=?2),
                ?4,?3
             FROM collaboration_memberships
             WHERE workspace_id=?2 AND subject_id=?3 AND id=?5 AND revision=?6
               AND role='admin' AND revoked=0 AND subject_kind='device'
               AND (expires_at IS NULL OR julianday(expires_at)>julianday(?4))",
            params![pilsner_domain::id("audit"), workspace, device, at, membership, revision],
        )?;
        ensure!(changed == 1, "paired export authorization changed");
        Ok(())
    }

    pub fn promote_memory(&mut self, current: &MemoryRecord, at: &str) -> Result<MemoryRecord> {
        ensure!(self.0.execute("UPDATE memory_records SET scope='shared',scope_id=workspace_id,promoted_at=?,revision=revision+1,updated_at=? WHERE id=? AND workspace_id=? AND revision=? AND updated_at=? AND scope!='shared'", params![at, at, current.id, current.workspace_id, current.revision, current.updated_at])? == 1, "memory changed or is already shared; search again");
        self.memory(&current.id)
    }

    pub fn delete_memory(
        &mut self,
        current: &MemoryRecord,
        expected_revision: i64,
    ) -> Result<bool> {
        if self.0.execute(
            "DELETE FROM memory_records WHERE id=?1 AND workspace_id=?2 AND revision=?3 AND updated_at=?4",
            params![current.id, current.workspace_id, expected_revision, current.updated_at],
        )? == 1
        {
            return Ok(true);
        }
        anyhow::bail!("memory changed or was deleted; search again")
    }

    /// A summary can change content, but cannot alter its scope or provenance.
    pub fn compact_memory(
        &mut self,
        current: &MemoryRecord,
        title: &str,
        body: &str,
        updated_at: &str,
        expected_revision: i64,
    ) -> Result<MemoryRecord> {
        ensure!(
            !title.trim().is_empty() && title.len() <= 256,
            "invalid memory title"
        );
        ensure!(
            !body.trim().is_empty() && body.len() <= 64 * 1024,
            "invalid memory body"
        );
        ensure!(
            self.0.execute(
                "UPDATE memory_records SET title=?1,body=?2,revision=revision+1,updated_at=?3 WHERE id=?4 AND workspace_id=?5 AND revision=?6 AND updated_at=?7",
                params![redact_secrets(title), redact_secrets(body), updated_at, current.id, current.workspace_id, expected_revision, current.updated_at],
            )? == 1,
            "memory revision conflict"
        );
        self.memory(&current.id)
    }

    /// Refuse an oversized export before returning any records.
    pub fn export_memory(
        &self,
        workspace_id: &str,
        scope: MemoryExportScope,
    ) -> Result<Vec<MemoryRecord>> {
        let mut stmt = self.0.prepare(
            "SELECT id,workspace_id,scope,scope_id,title,body,source_session_id,source_artifact_id,revision,created_at,updated_at,promoted_at,citations_json
             FROM memory_records WHERE workspace_id=?1 AND (scope='shared')=?2
             ORDER BY updated_at,id LIMIT ?3",
        )?;
        let mut rows = stmt.query(params![
            workspace_id,
            scope == MemoryExportScope::Shared,
            MEMORY_EXPORT_MAX_RECORDS as i64 + 1
        ])?;
        let mut records = Vec::new();
        let mut bytes = 2usize; // Array delimiters.
        while let Some(row) = rows.next()? {
            ensure!(
                records.len() < MEMORY_EXPORT_MAX_RECORDS,
                "memory export exceeds 500 records"
            );
            let mut record = Self::memory_row(row)?;
            for citation in &mut record.citations {
                citation.locator = redact_secrets(&citation.locator);
            }
            bytes += serde_json::to_vec(&record)?.len() + usize::from(!records.is_empty());
            ensure!(
                bytes <= MEMORY_EXPORT_MAX_BYTES,
                "memory export exceeds 2 MiB"
            );
            records.push(record);
        }
        Ok(records)
    }

    pub fn preview_memory_retention(
        &self,
        workspace_id: &str,
        cutoff: &str,
    ) -> Result<MemoryRetentionBatch> {
        memory_retention_batch(&self.0, workspace_id, cutoff)
    }

    pub fn apply_memory_retention(
        &mut self,
        workspace_id: &str,
        cutoff: &str,
        reviewed: &MemoryRetentionBatch,
    ) -> Result<usize> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            memory_retention_batch(&tx, workspace_id, cutoff)? == *reviewed,
            "memory changed; preview retention again"
        );
        for entry in &reviewed.entries {
            let affected = tx.execute(
                "DELETE FROM memory_records WHERE workspace_id=?1 AND id=?2 AND revision=?3 AND scope!='shared'",
                params![workspace_id, entry.id, entry.revision],
            )?;
            ensure!(affected == 1, "memory changed; preview retention again");
        }
        tx.commit()?;
        Ok(reviewed.entries.len())
    }

    fn memory_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryRecord> {
        let scope: String = row.get(2)?;
        Ok(MemoryRecord {
            id: row.get(0)?,
            workspace_id: row.get(1)?,
            scope: serde_json::from_value(serde_json::Value::String(scope))
                .map_err(|_| rusqlite::Error::InvalidQuery)?,
            scope_id: row.get(3)?,
            title: row.get(4)?,
            body: row.get(5)?,
            source_session_id: row.get(6)?,
            source_artifact_id: row.get(7)?,
            revision: row.get(8)?,
            created_at: row.get(9)?,
            updated_at: row.get(10)?,
            promoted_at: row.get(11)?,
            citations: serde_json::from_str(&row.get::<_, String>(12)?)
                .map_err(|_| rusqlite::Error::InvalidQuery)?,
        })
    }
}

fn memory_retention_batch(
    db: &Connection,
    workspace_id: &str,
    cutoff: &str,
) -> Result<MemoryRetentionBatch> {
    // Match on UTC instants, including legacy ISO date-only records, and leave
    // records with invalid timestamps alone.
    let mut stmt = db.prepare(
        "SELECT id,title,revision,updated_at FROM memory_records
         WHERE workspace_id=?1 AND scope!='shared' AND julianday(updated_at)<julianday(?2)
         ORDER BY julianday(updated_at),id LIMIT ?3",
    )?;
    let mut entries = stmt
        .query_map(
            params![
                workspace_id,
                cutoff,
                MEMORY_RETENTION_MAX_RECORDS as i64 + 1
            ],
            |row| {
                Ok(MemoryRetentionEntry {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    revision: row.get(2)?,
                    updated_at: row.get(3)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let has_more = entries.len() > MEMORY_RETENTION_MAX_RECORDS;
    entries.truncate(MEMORY_RETENTION_MAX_RECORDS);
    Ok(MemoryRetentionBatch { entries, has_more })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::memory::{MemoryCitation, MemoryScope};
    use pilsner_domain::{Workspace, id};
    use tempfile::tempdir;

    #[test]
    fn paired_memory_redacts_legacy_rows_before_matching_and_excerpting() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/paired-memory-project", "Memory", false)?;
        let workspace = store.create_workspace(
            "paired-memory-workspace",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Memory".into(),
                cwd: "/tmp/paired-memory-project".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let body_secret = "sk-FIXTURE-BOUNDARY-SECRET";
        let title_secret = "xyz123";
        let title = format!("{} token={title_secret}", "\u{00e9}".repeat(121));
        let body = format!("needle {} {body_secret}", "x".repeat(227));
        for name in ["legacy-first", "legacy-second"] {
            // Bypass the modern writer to model a row stored without redaction.
            store.0.execute(
                "INSERT INTO memory_records (id, workspace_id, scope, scope_id, title, body,
                 revision, created_at, updated_at, promoted_at)
                 VALUES (?1, ?2, 'shared', ?2, ?3, ?4, 1, 'old', 'old', 'old')",
                params![name, workspace.id, title, body],
            )?;
        }
        assert!(redact_secrets(&title).len() > 256);
        for secret in [body_secret, title_secret, "sk-FI"] {
            assert!(
                store
                    .search_published_memory(&workspace.id, secret, 20)?
                    .is_empty()
            );
        }
        let hits = store.search_published_memory(&workspace.id, "NEEDLE", 20)?;
        assert_eq!(
            hits.iter().map(|hit| hit.id.as_str()).collect::<Vec<_>>(),
            ["legacy-first", "legacy-second"]
        );
        for hit in hits {
            assert!(hit.title.len() <= 256 && !hit.title.contains(title_secret));
            assert_eq!(hit.excerpt.chars().count(), 240);
            assert!(hit.excerpt.ends_with("[REDA"), "{}", hit.excerpt);
            assert!(!hit.excerpt.contains("sk-"));
        }
        let exported = store.export_published_memory(&workspace.id)?;
        let text = serde_json::to_string(&exported)?;
        assert_eq!(exported.len(), 2);
        assert!(!text.contains(title_secret) && !text.contains(body_secret));
        store.0.execute(
            "UPDATE memory_records SET body=?1 WHERE id='legacy-second'",
            ["x".repeat(48 * 1024)],
        )?;
        assert!(store.export_published_memory(&workspace.id).is_err());
        store.0.execute(
            "DELETE FROM memory_records WHERE workspace_id=?1",
            [&workspace.id],
        )?;
        store.0.execute(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<257)
             INSERT INTO memory_records (id,workspace_id,scope,scope_id,title,body,revision,created_at,updated_at,promoted_at)
             SELECT 'row-'||x,?1,'shared',?1,'a','b',1,'c','u','p' FROM n",
            [&workspace.id],
        )?;
        assert!(store.export_published_memory(&workspace.id).is_err());
        Ok(())
    }

    #[test]
    fn memory_is_redacted_searchable_and_requires_explicit_promotion() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/memory-project", "Memory", false)?;
        let workspace = store.create_workspace(
            "memory-workspace",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Memory".into(),
                cwd: "/tmp/memory-project".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let record = store.create_memory(&MemoryRecord {
            id: id("memory"),
            workspace_id: workspace.id.clone(),
            scope: MemoryScope::Workspace,
            scope_id: workspace.id.clone(),
            title: "Provider setup".into(),
            body: "Use token=abc12345 for the staging provider".into(),
            source_session_id: Some("session".into()),
            source_artifact_id: None,
            revision: 1,
            created_at: "now".into(),
            updated_at: "now".into(),
            promoted_at: None,
            citations: vec![MemoryCitation {
                source_session_id: Some("session".into()),
                source_artifact_id: None,
                locator: "turn 4".into(),
            }],
        })?;
        assert!(!record.body.contains("abc12345"));
        assert!(matches!(record.scope, MemoryScope::Workspace));
        assert_eq!(
            store
                .search_memory(&workspace.id, "provider", 10, false)?
                .len(),
            1
        );
        let promoted = store.promote_memory(&record, "later")?;
        assert!(matches!(promoted.scope, MemoryScope::Shared));
        assert!(promoted.promoted_at.is_some());
        assert!(store.delete_memory(&promoted, promoted.revision)?);
        Ok(())
    }

    #[test]
    fn compaction_is_revisioned_exportable_and_retention_keeps_promoted_memory() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/memory-project-2", "Memory", false)?;
        let workspace = store.create_workspace(
            "memory-workspace-2",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Memory".into(),
                cwd: "/tmp/memory-project-2".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let record = MemoryRecord {
            id: id("compact"),
            workspace_id: workspace.id.clone(),
            scope: MemoryScope::Workspace,
            scope_id: workspace.id.clone(),
            title: "Summary".into(),
            body: "old token=abcdefghi".into(),
            source_session_id: Some("s".into()),
            source_artifact_id: None,
            revision: 1,
            created_at: "2020-01-01".into(),
            updated_at: "2020-01-01".into(),
            promoted_at: None,
            citations: vec![MemoryCitation {
                source_session_id: Some("s".into()),
                source_artifact_id: None,
                locator: "turn 1".into(),
            }],
        };
        store.create_memory(&record)?;
        let compacted =
            store.compact_memory(&record, &record.title, "new summary", "2020-01-02", 1)?;
        assert_eq!(compacted.revision, 2);
        assert_eq!(compacted.citations, record.citations);
        assert!(
            store
                .compact_memory(&record, &record.title, "stale", "2020-01-02", 1)
                .is_err()
        );
        assert_eq!(
            store
                .export_memory(&workspace.id, MemoryExportScope::Local)?
                .len(),
            1
        );
        let preview = store.preview_memory_retention(&workspace.id, "2021-01-01")?;
        assert_eq!(preview.entries.len(), 1);
        store.promote_memory(&compacted, "2020-01-03")?;
        assert!(
            store
                .apply_memory_retention(&workspace.id, "2021-01-01", &preview)
                .is_err()
        );
        assert!(
            store
                .export_memory(&workspace.id, MemoryExportScope::Local)?
                .is_empty()
        );
        assert_eq!(
            store
                .export_memory(&workspace.id, MemoryExportScope::Shared)?
                .len(),
            1
        );
        Ok(())
    }
}
