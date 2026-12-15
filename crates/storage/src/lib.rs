//! SQLite state for a single host. Commands hold no transaction across external work.
mod records;
mod rewind;
pub use rewind::{Rewind, RewindOutcome};
mod search;
pub use search::{IndexCursor, IndexReplay, IndexText};
mod turns;
mod worktree;
use anyhow::{Context, Result, ensure};
use pilsner_domain::id;
pub use pilsner_domain::{Agent, Event, Pending, Project, Workspace};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
pub use turns::{SteerResult, Window};

pub struct Store(Connection);

/// A caller supplies the same key and body when retrying a lost response.
fn receipt(
    tx: &Transaction<'_>,
    kind: &str,
    key: &str,
    body: &Value,
    prefix: &str,
) -> Result<(String, bool)> {
    ensure!(!key.is_empty() && key.len() <= 256, "invalid operation key");
    let digest = Sha256::digest(serde_json::to_vec(body)?).to_vec();
    let existing = tx
        .query_row(
            "SELECT digest,resource_id FROM operations WHERE kind=?1 AND key=?2",
            params![kind, key],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((saved, resource)) = existing {
        ensure!(
            saved == digest,
            "operation key already used for different input"
        );
        return Ok((resource, false));
    }
    let resource = id(prefix);
    tx.execute(
        "INSERT INTO operations VALUES (?1,?2,?3,?4,'accepted')",
        params![kind, key, digest, resource],
    )?;
    Ok((resource, true))
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(
            version <= 6,
            "unsupported schema version {version}; use a newer Pilsner"
        );
        if version == 0 {
            let tables:i64=db.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",[],|r|r.get(0))?;
            ensure!(tables == 0, "unrecognized database; refusing to overwrite");
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("001-host.sql"))?;
            tx.execute("INSERT INTO host VALUES(?1,1)", [id("srv")])?;
            tx.commit()?;
        }
        let reader: i64 = db.query_row("SELECT min_reader FROM host", [], |r| r.get(0))?;
        ensure!(reader <= 6, "database needs reader {reader}");
        if version < 6 {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 1 {
                tx.execute_batch(include_str!("002-provider-mode.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 2 {
                tx.execute_batch(include_str!("003-message-identity.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 3 {
                tx.execute_batch(include_str!("004-queue-sync.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 4 {
                tx.execute_batch(include_str!("005-rewind.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 5 {
                tx.execute_batch(include_str!("006-agent-usage.sql"))?;
            }
            tx.commit()?;
        }
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(Self(db))
    }

    pub fn server_id(&self) -> Result<String> {
        Ok(self.0.query_row("SELECT id FROM host", [], |r| r.get(0))?)
    }
    pub fn checkpoint(&self) -> Result<()> {
        self.0.execute_batch("PRAGMA wal_checkpoint(PASSIVE)")?;
        Ok(())
    }
    pub fn backup(&self, path: &Path) -> Result<()> {
        ensure!(!path.exists(), "backup already exists");
        self.0.backup("main", path, None)?;
        Ok(())
    }
    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut q = self.0.prepare("SELECT * FROM projects ORDER BY name,id")?;
        Ok(q.query_map([], records::project)?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn project(&self, id: &str) -> Result<Project> {
        self.0
            .query_row("SELECT * FROM projects WHERE id=?1", [id], records::project)
            .context("project not found")
    }
    pub fn register(&mut self, root: &str, name: &str, git: bool) -> Result<Project> {
        ensure!(
            Path::new(root).is_absolute() && !name.trim().is_empty(),
            "invalid project"
        );
        self.0.execute(
            "INSERT INTO projects VALUES (?1,?2,?3,?4) ON CONFLICT(root) DO NOTHING",
            params![id("prj"), name, root, if git { "git" } else { "directory" }],
        )?;
        Ok(self.0.query_row(
            "SELECT * FROM projects WHERE root=?1",
            [root],
            records::project,
        )?)
    }
    pub fn workspaces(&self, archived: bool) -> Result<Vec<Workspace>> {
        let mut q = self
            .0
            .prepare("SELECT * FROM workspaces WHERE archived=?1 ORDER BY rowid DESC")?;
        Ok(q.query_map([archived], records::workspace)?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn workspace(&self, id: &str) -> Result<Workspace> {
        self.0
            .query_row(
                "SELECT * FROM workspaces WHERE id=?1",
                [id],
                records::workspace,
            )
            .context("workspace not found")
    }
    pub fn create_workspace(&mut self, key: &str, ws: Workspace) -> Result<Workspace> {
        ensure!(
            Path::new(&ws.cwd).is_absolute() && !ws.name.trim().is_empty(),
            "invalid workspace"
        );
        let tx = self.0.transaction()?;
        let (id, new) = receipt(&tx, "workspace", key, &serde_json::to_value(&ws)?, "ws")?;
        if new {
            tx.execute("INSERT INTO workspaces(id,project_id,name,cwd,kind,background) VALUES(?1,?2,?3,?4,?5,?6)",params![id,ws.project_id,ws.name,ws.cwd,ws.kind,ws.background])?;
            tx.execute(
                "UPDATE operations SET phase='created' WHERE kind='workspace' AND key=?1",
                [key],
            )?;
        }
        tx.commit()?;
        self.workspace(&id)
    }
    pub fn set_workspace_archived(&mut self, id: &str, archived: bool) -> Result<()> {
        let tx = self.0.transaction()?;
        ensure!(!tx.prepare("SELECT 1 FROM agents WHERE workspace_id=?1 AND status IN ('running','initializing')")?.exists([id])?,"workspace has active agents");
        ensure!(
            tx.execute(
                "UPDATE workspaces SET archived=?1 WHERE id=?2",
                params![archived, id]
            )? == 1,
            "workspace not found"
        );
        tx.commit()?;
        Ok(())
    }
}
