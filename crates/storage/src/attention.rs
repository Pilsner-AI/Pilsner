//! Durable read state; pending permissions remain owned by the live host.
use super::{Result, Store};
use anyhow::ensure;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use std::collections::BTreeSet;

const MAX_REQUESTED: usize = 128;
const MAX_PROTECTED: usize = 4096;
const MAX_CHANGES: usize = 4096;

impl Store {
    pub fn mark_workspace_unread(
        &mut self,
        workspace: &str,
        protected: &[String],
    ) -> Result<Option<String>> {
        let protected = protect(protected)?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        active_workspace(&tx, workspace)?;
        let candidate: Option<String> = tx
            .query_row(
                "SELECT a.id FROM agents a
             WHERE a.workspace_id=?1 AND a.archived=0 AND a.internal=0 AND a.background=0
               AND a.status IN ('idle','closed','error') AND a.attention_reason IS NULL
               AND a.id NOT IN (SELECT value FROM json_each(?2))
               AND NOT EXISTS (
                   SELECT 1 FROM agents p WHERE p.id=a.parent_id AND p.workspace_id=a.workspace_id
                   AND p.archived=0 AND p.internal=0
               )
             ORDER BY a.updated DESC, a.id ASC LIMIT 1",
                params![workspace, protected],
                |row| row.get(0),
            )
            .optional()?;
        let Some(candidate) = candidate else {
            return Ok(None);
        };
        tx.execute(
            "UPDATE agents SET
                 attention_reason=CASE status WHEN 'error' THEN 'error' ELSE 'finished' END,
                 attention_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id=?1",
            [&candidate],
        )?;
        tx.commit()?;
        Ok(Some(candidate))
    }

    pub fn clear_workspace_attention(
        &mut self,
        workspace: &str,
        protected: &[String],
    ) -> Result<Vec<String>> {
        let protected = protect(protected)?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        active_workspace(&tx, workspace)?;
        let ids = {
            let mut stmt = tx.prepare(
                "SELECT a.id FROM agents a WHERE a.workspace_id=?1 AND a.archived=0
                 AND a.internal=0 AND a.attention_reason IS NOT NULL
                 AND a.id NOT IN (SELECT value FROM json_each(?2))
                 ORDER BY a.id LIMIT ?3",
            )?;
            stmt.query_map(
                params![workspace, protected, (MAX_CHANGES + 1) as i64],
                |row| row.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        ensure!(
            ids.len() <= MAX_CHANGES,
            "workspace attention change limit exceeded"
        );
        let changed = clear(&tx, ids.iter().map(String::as_str))?;
        tx.commit()?;
        Ok(changed)
    }

    pub fn clear_agent_attention(
        &mut self,
        ids: &[String],
        protected: &[String],
    ) -> Result<Vec<String>> {
        ensure!(
            ids.len() <= MAX_REQUESTED && ids.iter().all(|id| valid_id(id)),
            "invalid agent attention batch"
        );
        validate_protected(protected)?;
        let protected: BTreeSet<&str> = protected.iter().map(String::as_str).collect();
        let ids: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut exists = tx.prepare("SELECT 1 FROM agents WHERE id=?1")?;
            for id in &ids {
                ensure!(exists.exists([id])?, "agent not found");
            }
        }
        let changed = clear(&tx, ids.into_iter().filter(|id| !protected.contains(id)))?;
        tx.commit()?;
        Ok(changed)
    }
}

fn clear<'a>(tx: &Transaction<'_>, ids: impl Iterator<Item = &'a str>) -> Result<Vec<String>> {
    let mut stmt = tx.prepare(
        "UPDATE agents SET attention_reason=NULL, attention_at=NULL
         WHERE id=?1 AND archived=0 AND internal=0 AND attention_reason IS NOT NULL",
    )?;
    let mut changed = Vec::new();
    for id in ids {
        if stmt.execute([id])? == 1 {
            changed.push(id.to_owned());
        }
    }
    Ok(changed)
}

fn active_workspace(tx: &Transaction<'_>, id: &str) -> Result<()> {
    ensure!(valid_id(id), "invalid workspace ID");
    ensure!(
        tx.prepare("SELECT 1 FROM workspaces WHERE id=?1 AND archived=0")?
            .exists([id])?,
        "workspace not found"
    );
    Ok(())
}

fn protect(ids: &[String]) -> Result<String> {
    validate_protected(ids)?;
    Ok(serde_json::to_string(ids)?)
}

fn validate_protected(ids: &[String]) -> Result<()> {
    ensure!(
        ids.len() <= MAX_PROTECTED && ids.iter().all(|id| valid_id(id)),
        "invalid protected attention batch"
    );
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn fixture(db: &std::path::Path) -> Result<Store> {
        let store = Store::open(db)?;
        store.0.execute(
            "INSERT INTO projects(id,name,root,kind) VALUES('p','Project','/fixture','directory')",
            [],
        )?;
        for workspace in ["workspace", "sibling", "archived"] {
            store.0.execute(
                "INSERT INTO workspaces(id,project_id,name,cwd,kind,archived) VALUES(?1,'p',?1,'/fixture','directory',?2)",
                params![workspace,workspace=="archived"],
            )?;
        }
        Ok(store)
    }

    fn agent(store: &Store, id: &str, workspace: &str, status: &str, updated: &str) -> Result<()> {
        store.0.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,updated,background)
             VALUES(?1,?2,'codex',?1,?3,?4,0)",
            params![id, workspace, status, updated],
        )?;
        Ok(())
    }

    fn unread(store: &Store, id: &str) -> Result<()> {
        store.0.execute(
            "UPDATE agents SET attention_reason='finished',attention_at='fixture' WHERE id=?1",
            [id],
        )?;
        Ok(())
    }

    fn reason(store: &Store, id: &str) -> Result<Option<String>> {
        Ok(store.0.query_row(
            "SELECT attention_reason FROM agents WHERE id=?1",
            [id],
            |row| row.get(0),
        )?)
    }

    #[test]
    fn marks_the_newest_visible_settled_root_with_stable_ties() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut store = fixture(&temp.path().join("db"))?;
        for (id, workspace, status, updated) in [
            ("a", "workspace", "error", "8"),
            ("b", "workspace", "idle", "8"),
            ("cross", "sibling", "idle", "9"),
            ("child", "workspace", "idle", "9"),
            ("protected", "workspace", "idle", "9"),
            ("internal", "workspace", "idle", "9"),
            ("background", "workspace", "idle", "9"),
            ("running", "workspace", "running", "9"),
        ] {
            agent(&store, id, workspace, status, updated)?;
        }
        store.0.execute_batch(
            "UPDATE agents SET parent_id='a' WHERE id='child';
             UPDATE agents SET parent_id='cross' WHERE id='a';
             UPDATE agents SET internal=1 WHERE id='internal';
             UPDATE agents SET background=1 WHERE id='background';",
        )?;
        let protected = ["protected".to_owned()];
        assert_eq!(
            store
                .mark_workspace_unread("workspace", &protected)?
                .as_deref(),
            Some("a")
        );
        assert_eq!(reason(&store, "a")?.as_deref(), Some("error"));
        assert_eq!(
            store
                .mark_workspace_unread("workspace", &protected)?
                .as_deref(),
            Some("b")
        );
        assert_eq!(reason(&store, "b")?.as_deref(), Some("finished"));
        assert_eq!(store.mark_workspace_unread("workspace", &protected)?, None);
        assert!(store.mark_workspace_unread("archived", &protected).is_err());
        assert_eq!(reason(&store, "protected")?, None);
        Ok(())
    }

    #[test]
    fn clears_are_atomic_scoped_and_replay_as_noops() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("db");
        let mut store = fixture(&db)?;
        for (id, workspace) in [
            ("first", "workspace"),
            ("background", "workspace"),
            ("guarded", "workspace"),
            ("internal", "workspace"),
            ("archived-agent", "workspace"),
            ("elsewhere", "sibling"),
        ] {
            agent(&store, id, workspace, "idle", "1")?;
            unread(&store, id)?;
        }
        store.0.execute_batch(
            "UPDATE agents SET internal=1 WHERE id='internal';
             UPDATE agents SET archived=1 WHERE id='archived-agent';
             UPDATE agents SET background=1 WHERE id='background';",
        )?;
        let protected = ["guarded".to_owned()];
        assert!(
            store
                .clear_agent_attention(&["first".into(), "unknown".into()], &protected)
                .is_err()
        );
        assert_eq!(reason(&store, "first")?.as_deref(), Some("finished"));
        assert_eq!(
            store.clear_workspace_attention("workspace", &protected)?,
            ["background", "first"]
        );
        drop(store);
        let mut store = Store::open(&db)?;
        assert!(
            store
                .clear_workspace_attention("workspace", &protected)?
                .is_empty()
        );
        assert!(
            store
                .clear_workspace_attention("archived", &protected)
                .is_err()
        );
        for id in ["guarded", "elsewhere", "internal", "archived-agent"] {
            assert_eq!(reason(&store, id)?.as_deref(), Some("finished"));
        }
        let batch = ["elsewhere".into(), "guarded".into(), "elsewhere".into()];
        assert_eq!(
            store.clear_agent_attention(&batch, &protected)?,
            ["elsewhere"]
        );
        assert!(store.clear_agent_attention(&batch, &protected)?.is_empty());
        assert_eq!(reason(&store, "guarded")?.as_deref(), Some("finished"));
        Ok(())
    }

    #[test]
    fn concurrent_marks_do_not_select_the_same_agent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("db");
        let store = fixture(&db)?;
        agent(&store, "a", "workspace", "closed", "2")?;
        agent(&store, "b", "workspace", "idle", "1")?;
        drop(store);
        let barrier = Barrier::new(2);
        let mut results = std::thread::scope(|scope| {
            let threads = [0, 1].map(|_| {
                let barrier = &barrier;
                let db = &db;
                scope.spawn(move || {
                    let store = Store::open(db);
                    barrier.wait();
                    store?.mark_workspace_unread("workspace", &[])
                })
            });
            threads
                .map(|thread| thread.join().unwrap())
                .into_iter()
                .collect::<Result<Vec<_>>>()
        })?;
        results.sort_unstable();
        assert_eq!(results, [Some("a".into()), Some("b".into())]);
        Ok(())
    }
}
