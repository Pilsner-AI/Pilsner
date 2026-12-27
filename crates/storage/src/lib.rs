//! SQLite state for a single host. Commands hold no transaction across external work.
mod activity;
mod agent_deletion;
mod annotations;
mod archive;
mod archive_match;
mod attention;
mod automation_directory;
pub use annotations::{agent_labels, entity_metadata, normalized_title};
pub use archive::ArchiveHead;
mod backup;
mod codex_history;
mod mobile_push;
pub use codex_history::{CodexHistoryCursor, SavedCodexTurn};
mod diagnostics;
mod directory;
mod project_clone;
mod project_directory;
mod project_icons;
pub use project_directory::DirectoryClaim;
mod finish;
mod forge_operations;
mod fork_context;
pub use forge_operations::{ForgeClaim, ForgeOutcome};
mod handoff;
mod provider_children;
mod provider_switch;
pub use directory::{TerminalPriorities, WorkspacePage, WorkspaceRow};
pub use finish::FinishState;
pub use provider_switch::switch_target;
mod history;
mod paired_prompt;
mod project_registration;
pub use project_registration::ProjectRemovalPlan;
mod prompt_parts;
pub use history::{HistoryPage, HistoryRow};
pub use prompt_parts::{ClaimedPrompt, PromptParts, TurnTrigger};
mod records;
mod rewind;
mod scheduled_runs;
pub use rewind::{Rewind, RewindOutcome, retirement_suffix};
mod checkout_edits;
mod creations;
pub use creations::CreationClaim;
mod search;
mod session_metadata;
pub use checkout_edits::{CheckoutClaim, CheckoutEdit};
pub use search::{IndexCursor, IndexReplay, IndexText};
pub use session_metadata::{CodexThreadMetadata, codex_thread_metadata};
mod turns;
mod upload_references;
mod wal_checkpoint;
mod whole_turns;
mod workspace_actions;
pub use workspace_actions::MergedHead;
mod workspace_labels;
mod worktree;
use anyhow::{Context, Result, ensure};
use pilsner_domain::id;
pub use pilsner_domain::{Agent, Event, Pending, Project, Workspace};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
pub use wal_checkpoint::{CheckpointOutcome, WalCheckpoint};

const HOST_SYNCHRONOUS: &str = "NORMAL";
const SCHEMA_VERSION: i64 = 33;
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
pub use turns::{DispatchHead, LaunchSettings, SteerResult, TimelineHead, TurnWriteTiming, Window};

/// Add the JSON bytes to a SHA-256 digest without buffering the whole value.
pub fn update_json_digest(
    digest: &mut Sha256,
    value: &(impl serde::Serialize + ?Sized),
) -> serde_json::Result<()> {
    struct Writer<'a>(&'a mut Sha256);

    impl std::io::Write for Writer<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    serde_json::to_writer(Writer(digest), value)
}

pub struct Store(Connection);

/// A caller supplies the same key and body when retrying a lost response.
fn receipt(
    tx: &Transaction<'_>,
    kind: &str,
    key: &str,
    body: &Value,
    prefix: &str,
) -> Result<(String, bool)> {
    creation_receipt(
        tx,
        kind,
        CreationIdentity {
            key,
            requested: None,
        },
        body,
        prefix,
    )
}

#[derive(Clone, Copy)]
pub struct CreationIdentity<'a> {
    pub key: &'a str,
    pub requested: Option<&'a str>,
}

pub fn valid_selected_workspace_id(id: &str) -> bool {
    id.strip_prefix("wks_")
        .is_some_and(|token| token.len() == 16 && token.bytes().all(lower_hex))
}

pub fn valid_selected_agent_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => lower_hex(b),
        })
        && (matches!(
            id,
            "00000000-0000-0000-0000-000000000000" | "ffffffff-ffff-ffff-ffff-ffffffffffff"
        ) || (matches!(id.as_bytes()[14], b'1'..=b'8')
            && matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b')))
}

fn lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn ensure_selected_id_free(db: &Connection, kind: &str, requested: &str) -> Result<()> {
    match kind {
        "agent" => {
            ensure!(
                valid_selected_agent_id(requested),
                "invalid selected agent identity"
            );
            // Scheduled-agent wire IDs can also resolve the generated agt_ spelling.
            let alias = format!("agt_{}", requested.replace('-', ""));
            ensure!(
                !db.prepare_cached(
                    "SELECT 1 FROM agents WHERE id IN (?1,?2)
                     UNION ALL SELECT 1 FROM operations WHERE resource_id IN (?1,?2)"
                )?
                .exists(params![requested, alias])?,
                "agent identity already reserved"
            );
        }
        "workspace" => {
            ensure!(
                valid_selected_workspace_id(requested),
                "invalid selected workspace identity"
            );
            ensure!(
                !db.prepare_cached(
                    "SELECT 1 FROM workspaces WHERE id=?1
                     UNION ALL SELECT 1 FROM operations WHERE resource_id=?1"
                )?
                .exists([requested])?,
                "workspace identity already reserved"
            );
        }
        _ => anyhow::bail!("unexpected selected resource kind"),
    }
    Ok(())
}

fn creation_receipt(
    tx: &Transaction<'_>,
    kind: &str,
    identity: CreationIdentity<'_>,
    body: &Value,
    prefix: &str,
) -> Result<(String, bool)> {
    let CreationIdentity { key, requested } = identity;
    ensure!(!key.is_empty() && key.len() <= 256, "invalid operation key");
    // Legacy retries must use the original digest bytes.
    let bytes = match requested {
        Some(id) => serde_json::to_vec(&(body, id))?,
        None => serde_json::to_vec(body)?,
    };
    let digest = Sha256::digest(bytes).to_vec();
    let existing = tx
        .query_row(
            "SELECT digest,resource_id FROM operations WHERE kind=?1 AND key=?2",
            params![kind, key],
            |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((saved, resource)) = existing {
        ensure!(
            saved == digest && requested.is_none_or(|id| id == resource),
            "operation key already used for different input"
        );
        return Ok((resource, false));
    }
    let resource = if let Some(requested) = requested {
        ensure_selected_id_free(tx, kind, requested)?;
        requested.to_owned()
    } else {
        id(prefix)
    };
    tx.execute(
        "INSERT INTO operations VALUES (?1,?2,?3,?4,'accepted')",
        params![kind, key, digest, resource],
    )?;
    Ok((resource, true))
}

impl Store {
    /// Keep the page, agent and provider segment in one WAL snapshot, outside
    /// the single writer's queue. The reader cannot create a missing database.
    pub fn read_snapshot<T>(path: &Path, read: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let reader = Self(db);
        let tx = reader.0.unchecked_transaction()?;
        let value = read(&reader)?;
        tx.commit()?;
        Ok(value)
    }

    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_backups(path, &path.with_file_name("backups"))
    }
    pub fn open_with_backups(path: &Path, backups: &Path) -> Result<Self> {
        let existing = match path.symlink_metadata() {
            Ok(meta) => {
                ensure!(
                    meta.is_file() && meta.len() > 0,
                    "existing host database is empty or not a regular file; restore from backup"
                );
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        if !existing {
            for suffix in ["-wal", "-shm", "-journal"] {
                let mut sidecar = path.as_os_str().to_owned();
                sidecar.push(suffix);
                ensure!(
                    matches!(std::fs::symlink_metadata(sidecar), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
                    "host database missing but SQLite sidecar present; restore from backup"
                );
            }
        }
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(
            (0..=SCHEMA_VERSION).contains(&version),
            "unsupported schema version {version}; use a newer Pilsner"
        );
        if version == 0 {
            ensure!(!existing, "unversioned host database; refusing to recreate");
            let tables:i64=db.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",[],|r|r.get(0))?;
            ensure!(tables == 0, "unrecognized database; refusing to overwrite");
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("001-host.sql"))?;
            tx.execute("INSERT INTO host VALUES(?1,1)", [id("srv")])?;
            tx.commit()?;
        }
        let reader: i64 = db.query_row("SELECT min_reader FROM host", [], |r| r.get(0))?;
        ensure!(reader <= SCHEMA_VERSION, "database needs reader {reader}");
        if version < SCHEMA_VERSION {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            ensure!(
                (1..=SCHEMA_VERSION).contains(&current),
                "schema version changed while opening"
            );
            if existing && current < SCHEMA_VERSION {
                backup::before_upgrade(path, backups, current)
                    .context("could not back up host before schema upgrade")?;
            }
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
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 6 {
                tx.execute_batch(include_str!("007-thinking.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 7 {
                tx.execute_batch(include_str!("008-archive.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 8 {
                tx.execute_batch(include_str!("009-archive-heads.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 9 {
                tx.execute_batch(include_str!("010-agent-options.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 10 {
                tx.execute_batch(include_str!("011-prompt-parts.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 11 {
                tx.execute_batch(include_str!("012-queue-sender.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 12 {
                tx.execute_batch(include_str!("013-provider-switch.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 13 {
                tx.execute_batch(include_str!("014-annotations.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 14 {
                tx.execute_batch(include_str!("015-project-names.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 15 {
                tx.execute_batch(include_str!("016-agent-instructions.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 16 {
                tx.execute_batch(include_str!("017-scheduled-workspaces.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 17 {
                tx.execute_batch(include_str!("018-send-outcomes.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 18 {
                tx.execute_batch(include_str!("019-project-icons.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 19 {
                tx.execute_batch(include_str!("020-agent-attention.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 20 {
                tx.execute_batch(include_str!("021-deferred-attention.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 21 {
                tx.execute_batch(include_str!("022-turn-output.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 22 {
                tx.execute_batch(include_str!("023-agent-environment.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 23 {
                tx.execute_batch(include_str!("024-session-attachments.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 24 {
                tx.execute_batch(include_str!("025-forge-operations.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 25 {
                tx.execute_batch(include_str!("026-provider-children.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 26 {
                tx.execute_batch(include_str!("027-wire-creations.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 27 {
                tx.execute_batch(include_str!("028-agent-tool-policy.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 28 {
                tx.execute_batch(include_str!("029-agent-mcp-servers.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 29 {
                tx.execute_batch(include_str!("030-mobile-push.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 30 {
                tx.execute_batch(include_str!("031-turn-trigger.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 31 {
                tx.execute_batch(include_str!("032-recoverable-project-removal.sql"))?;
            }
            if tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == 32 {
                tx.execute_batch(include_str!("033-merge-archive.sql"))?;
            }
            ensure!(
                tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?
                    == SCHEMA_VERSION,
                "incomplete host schema migration"
            );
            tx.commit()?;
        }
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", HOST_SYNCHRONOUS)?;
        Ok(Self(db))
    }

    pub fn server_id(&self) -> Result<String> {
        Ok(self.0.query_row("SELECT id FROM host", [], |r| r.get(0))?)
    }
    pub fn total_changes(&self) -> u64 {
        self.0.total_changes()
    }

    pub fn checkpoint(&self) -> Result<()> {
        self.0.execute_batch("PRAGMA wal_checkpoint(PASSIVE)")?;
        Ok(())
    }
    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut q = self
            .0
            .prepare("SELECT * FROM projects WHERE archived_registration=0 ORDER BY coalesce(custom_name,name),id")?;
        Ok(q.query_map([], records::project)?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Archived workspaces still own their files. A folder operation in
    /// a parent checkout must not move or remove a nested registration.
    pub fn nested_checkout_roots(&self, root: &Path) -> Result<Vec<std::path::PathBuf>> {
        let mut statement = self
            .0
            .prepare("SELECT root FROM projects UNION SELECT cwd FROM workspaces")?;
        let mut rows = statement.query([])?;
        let mut paths = Vec::new();
        while let Some(row) = rows.next()? {
            let path = Path::new(row.get_ref(0)?.as_str()?);
            if path != root && path.starts_with(root) {
                paths.push(path.to_owned());
            }
        }
        Ok(paths)
    }
    pub fn project(&self, id: &str) -> Result<Project> {
        self.0
            .query_row("SELECT * FROM projects WHERE id=?1", [id], records::project)
            .context("project not found")
    }
    /// A project with no checkout yet is active. Retiring every checkout hides its settings.
    pub fn settings_project(&self, root: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row(
                "SELECT p.id FROM projects p WHERE p.root=?1 AND p.archived_registration=0 AND (
                NOT EXISTS(SELECT 1 FROM workspaces w WHERE w.project_id=p.id)
                OR EXISTS(SELECT 1 FROM workspaces w WHERE w.project_id=p.id AND w.archived=0)
             )",
                [root],
                |row| row.get(0),
            )
            .optional()?)
    }
    pub fn register(&mut self, root: &str, name: &str, git: bool) -> Result<Project> {
        self.register_project(root, name, git)
            .map(|(project, _)| project)
    }

    pub fn register_project(
        &mut self,
        root: &str,
        name: &str,
        git: bool,
    ) -> Result<(Project, bool)> {
        register_project(&self.0, root, name, git)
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
        self.create_workspace_with_metadata(key, ws, None, &Value::Null)
    }
    pub fn create_workspace_with_metadata(
        &mut self,
        key: &str,
        ws: Workspace,
        title: Option<String>,
        metadata: &Value,
    ) -> Result<Workspace> {
        let tx = self.0.transaction()?;
        let id = write_workspace(
            &tx,
            CreationIdentity {
                key,
                requested: None,
            },
            &ws,
            title,
            metadata,
            None,
        )?;
        tx.commit()?;
        self.workspace(&id)
    }
    pub fn set_workspace_archived(&mut self, id: &str, archived: bool) -> Result<()> {
        self.archive_workspace(id, archived).map(|_| ())
    }
    pub fn archive_workspace(&mut self, id: &str, archived: bool) -> Result<Option<String>> {
        let tx = self.0.transaction()?;
        ensure!(!tx.prepare("SELECT 1 FROM agents WHERE workspace_id=?1 AND status IN ('running','initializing')")?.exists([id])?,"workspace has active agents");
        if !archived {
            workspace_actions::restore_agents(&tx, id)?;
            tx.execute(
                "UPDATE projects SET archived_registration=0 WHERE archived_registration=1
                 AND id=(SELECT project_id FROM workspaces WHERE id=?1)",
                [id],
            )?;
        }
        let at = tx
            .query_row(
                "UPDATE workspaces SET archived=?1, archived_at=CASE WHEN ?1 THEN
             coalesce(archived_at,strftime('%Y-%m-%dT%H:%M:%fZ','now')) ELSE NULL END
             WHERE id=?2 RETURNING archived_at",
                params![archived, id],
                |row| row.get(0),
            )
            .optional()?
            .context("workspace not found")?;
        tx.commit()?;
        Ok(at)
    }
}

fn register_project(db: &Connection, root: &str, name: &str, git: bool) -> Result<(Project, bool)> {
    ensure!(
        Path::new(root).is_absolute() && !name.trim().is_empty(),
        "invalid project"
    );
    let inserted = db.execute(
        "INSERT INTO projects(id,name,root,kind) VALUES (?1,?2,?3,?4) ON CONFLICT(root) DO NOTHING",
        params![id("prj"), name, root, if git { "git" } else { "directory" }],
    )?;
    let project = db.query_row(
        "SELECT * FROM projects WHERE root=?1",
        [root],
        records::project,
    )?;
    let restored = db.execute(
        "UPDATE projects SET archived_registration=0 WHERE id=?1 AND archived_registration=1",
        [&project.id],
    )?;
    Ok((project, inserted == 1 || restored == 1))
}

// Generate directory times only after the operation key has been bound to
// the caller's input. Retries must neither change that digest nor reset age.
const INSERT_WORKSPACE: &str = "
    INSERT INTO workspaces(id,project_id,name,cwd,kind,background,metadata)
    VALUES(?1,?2,?3,?4,?5,?6,json_set(?7,
        '$.createdAt',strftime('%Y-%m-%dT%H:%M:%fZ','now'),
        '$.updatedAt',strftime('%Y-%m-%dT%H:%M:%fZ','now')))";

fn write_workspace(
    tx: &Transaction<'_>,
    identity: CreationIdentity<'_>,
    ws: &Workspace,
    title: Option<String>,
    metadata: &Value,
    parent: Option<&str>,
) -> Result<String> {
    ensure!(
        Path::new(&ws.cwd).is_absolute() && !ws.name.trim().is_empty(),
        "invalid workspace"
    );
    let metadata = entity_metadata(metadata)?;
    let mut record = serde_json::to_value(ws)?;
    let mut fields = serde_json::json!({});
    // Before v14 a supplied workspace title was already part of 'name'.
    if let Some(title) = title {
        ensure!(
            title == ws.name,
            "workspace title does not match display name"
        );
        fields["title"] = Value::String(title);
    }
    if !metadata.is_empty() {
        fields["metadata"] = serde_json::to_value(metadata)?;
        record["metadata"] = fields["metadata"].clone();
    }
    if let Some(parent) = parent {
        fields["parentWorkspaceId"] = serde_json::json!(parent);
        record["parentWorkspaceId"] = fields["parentWorkspaceId"].clone();
    }
    let (id, new) = creation_receipt(tx, "workspace", identity, &record, "ws")?;
    if new {
        ensure!(
            tx.prepare("SELECT 1 FROM projects WHERE id=?1 AND archived_registration=0")?
                .exists([&ws.project_id])?,
            "restore or add the project before opening a new workspace"
        );
        tx.execute(
            INSERT_WORKSPACE,
            params![
                id,
                ws.project_id,
                ws.name,
                ws.cwd,
                ws.kind,
                ws.background,
                fields.to_string()
            ],
        )?;
        tx.execute(
            "UPDATE operations SET phase='created' WHERE kind='workspace' AND key=?1",
            [identity.key],
        )?;
    }
    Ok(id)
}
