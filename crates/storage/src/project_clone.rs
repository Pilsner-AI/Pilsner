//! Persist clone intent before filesystem work, then publish one Git project.
use super::{
    DirectoryClaim, Project, Result, Store, Transaction, ensure, params, receipt, records,
};
use anyhow::Context;
use rusqlite::TransactionBehavior;
use serde_json::json;
use std::path::{Component, Path, PathBuf};

const KIND: &str = "project_clone";

impl Store {
    /// Reserve an operation for a normalized destination and a canonical clone URL.
    /// Only the initial caller may perform the clone; the URL is kept out of SQLite.
    pub fn reserve_project_clone(
        &mut self,
        key: &str,
        root: &str,
        remote: &str,
    ) -> Result<DirectoryClaim> {
        let root = clone_root(root)?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (id, new) = receipt(&tx, KIND, key, &json!([root, remote]), "prj")?;
        let claim = if new {
            if tx
                .prepare("SELECT 1 FROM projects WHERE root=?1")?
                .exists([&root])?
            {
                record_failure(&tx, key, "directory_exists")?;
                DirectoryClaim::Failed("directory_exists".into())
            } else {
                DirectoryClaim::Create
            }
        } else {
            let phase = clone_phase(&tx, key)?;
            match phase.as_str() {
                "created" => DirectoryClaim::Published(published_project(&tx, &id, &root)?),
                "accepted" => DirectoryClaim::Uncertain,
                _ => DirectoryClaim::Failed(
                    phase
                        .strip_prefix("failed:")
                        .context("invalid clone receipt")?
                        .into(),
                ),
            }
        };
        tx.commit()?;
        Ok(claim)
    }

    pub fn fail_project_clone(&mut self, key: &str, reason: &str) -> Result<()> {
        ensure!(
            matches!(
                reason,
                "directory_exists"
                    | "permission_denied"
                    | "parent_directory_not_found"
                    | "filesystem_error"
                    | "clone_failed"
                    | "clone_timeout"
                    | "clone_interrupted"
                    | "changed_source"
            ),
            "invalid failure code"
        );
        record_failure(&self.0, key, reason)
    }

    /// Publish a verified clone without opening a workspace.
    pub fn publish_project_clone(
        &mut self,
        key: &str,
        root: &str,
        remote: &str,
    ) -> Result<Project> {
        let root = clone_root(root)?;
        let name = Path::new(&root)
            .file_name()
            .and_then(|part| part.to_str())
            .context("invalid clone directory name")?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (id, new) = receipt(&tx, KIND, key, &json!([root, remote]), "prj")?;
        ensure!(!new, "clone reservation missing");
        let phase = clone_phase(&tx, key)?;
        if phase == "accepted" {
            // An independent registration may win after reservation. A clone
            // receipt must always refer to its own project, never adopt that row.
            let inserted = tx.execute(
                "INSERT INTO projects(id,name,root,kind) VALUES(?1,?2,?3,'git')
                 ON CONFLICT(root) DO NOTHING",
                params![id, name, root],
            )?;
            if inserted == 0 {
                record_failure(&tx, key, "directory_exists")?;
                tx.commit()?;
                anyhow::bail!("directory_exists")
            }
            tx.execute(
                "UPDATE operations SET phase='created' WHERE kind=?1 AND key=?2",
                params![KIND, key],
            )?;
        } else if let Some(reason) = phase.strip_prefix("failed:") {
            anyhow::bail!("{reason}")
        } else {
            ensure!(phase == "created", "invalid clone receipt");
        }
        let project = published_project(&tx, &id, &root)?;
        tx.commit()?;
        Ok(project)
    }
}

fn clone_root(root: &str) -> Result<String> {
    let path = Path::new(root);
    ensure!(
        path.is_absolute()
            && path.file_name().is_some()
            && !path.components().any(|part| part == Component::ParentDir)
            && !root.contains('\0'),
        "invalid clone destination"
    );
    // The caller normalizes the parent on disk before reserving. Normalizing
    // separators and dots here is lexical, so retries need no filesystem access.
    path.components()
        .collect::<PathBuf>()
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid clone destination"))
}

fn clone_phase(tx: &Transaction<'_>, key: &str) -> Result<String> {
    Ok(tx.query_row(
        "SELECT phase FROM operations WHERE kind=?1 AND key=?2",
        params![KIND, key],
        |row| row.get(0),
    )?)
}

fn record_failure(db: &rusqlite::Connection, key: &str, reason: &str) -> Result<()> {
    ensure!(
        db.execute(
            "UPDATE operations SET phase=?3 WHERE kind=?1 AND key=?2 AND phase='accepted'",
            params![KIND, key, format!("failed:{reason}")],
        )? == 1,
        "clone reservation unavailable"
    );
    Ok(())
}

fn published_project(tx: &Transaction<'_>, id: &str, root: &str) -> Result<Project> {
    // Clone replies describe the original registration; later edits to the
    // project's name or icon are visible through ordinary project reads.
    Ok(tx.query_row(
        "SELECT id,name,root,kind,NULL AS custom_name,NULL AS custom_icon_revision
         FROM projects WHERE id=?1 AND root=?2 AND kind='git'",
        params![id, root],
        records::project,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    const REMOTE: &str = "https://example.invalid/org/fixture.git";
    const OTHER_REMOTE: &str = "https://example.invalid/org/other.git";

    #[test]
    fn clone_receipts_survive_restart_and_bind_destination_and_source() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("host.db");
        let path = |name| {
            temp.path()
                .join(name)
                .into_os_string()
                .into_string()
                .unwrap()
        };
        let root = path("done");
        let denied = path("denied");
        let interrupted = path("interrupted");
        let mut store = Store::open(&db)?;
        for (key, root) in [
            ("done", &root),
            ("denied", &denied),
            ("interrupted", &interrupted),
        ] {
            assert!(matches!(
                store.reserve_project_clone(key, root, REMOTE)?,
                DirectoryClaim::Create
            ));
        }
        assert!(
            store
                .publish_project_clone("done", &root, OTHER_REMOTE)
                .is_err()
        );
        assert!(
            store
                .publish_project_clone("missing", &root, REMOTE)
                .is_err()
        );
        let project = store.publish_project_clone("done", &root, REMOTE)?;
        store.fail_project_clone("denied", "permission_denied")?;
        assert!(store.fail_project_clone("denied", "clone_failed").is_err());
        assert!(store.fail_project_clone("done", "clone_failed").is_err());
        assert!(store.fail_project_clone("interrupted", REMOTE).is_err());
        store.0.execute(
            "UPDATE projects SET custom_name='Renamed' WHERE id=?1",
            [&project.id],
        )?;
        drop(store);

        let mut store = Store::open(&db)?;
        let alias = temp.path().join(".").join("done");
        assert!(matches!(
            store.reserve_project_clone("done", alias.to_str().unwrap(), REMOTE)?,
            DirectoryClaim::Published(existing) if existing == project
        ));
        assert_eq!(store.publish_project_clone("done", &root, REMOTE)?, project);
        assert_eq!(project.kind, "git");
        assert_eq!(project.name, "done");
        assert_eq!(project.root, root);
        assert!(
            store
                .reserve_project_clone("done", &root, OTHER_REMOTE)
                .is_err()
        );
        assert!(
            store
                .reserve_project_clone("done", &denied, REMOTE)
                .is_err()
        );
        assert!(matches!(
            store.reserve_project_clone("denied", &denied, REMOTE)?,
            DirectoryClaim::Failed(code) if code == "permission_denied"
        ));
        assert!(matches!(
            store.reserve_project_clone("interrupted", &interrupted, REMOTE)?,
            DirectoryClaim::Uncertain
        ));
        assert!(matches!(
            store.reserve_project_clone("new-key", &root, OTHER_REMOTE)?,
            DirectoryClaim::Failed(code) if code == "directory_exists"
        ));
        assert!(
            store
                .publish_project_clone("denied", &denied, REMOTE)
                .is_err()
        );
        assert_eq!(store.projects()?.len(), 1);
        assert!(store.workspaces(false)?.is_empty());
        Ok(())
    }

    #[test]
    fn concurrent_clone_reservations_have_one_winner_and_cannot_adopt_another_project() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("host.db");
        let destination = temp.path().join("target");
        let root = destination.to_str().context("fixture path")?;
        let mut store = Store::open(&db)?;
        let barrier = Barrier::new(2);
        let claims = std::thread::scope(|scope| {
            let threads = [(); 2].map(|()| {
                let db = &db;
                let barrier = &barrier;
                scope.spawn(move || {
                    let opened = Store::open(db);
                    barrier.wait();
                    opened?.reserve_project_clone("clone", root, REMOTE)
                })
            });
            let [first, second] = threads.map(|thread| thread.join().unwrap());
            Ok::<_, anyhow::Error>((first?, second?))
        })?;
        assert!(matches!(
            claims,
            (DirectoryClaim::Create, DirectoryClaim::Uncertain)
                | (DirectoryClaim::Uncertain, DirectoryClaim::Create)
        ));

        let (existing, new) = store.add_project("other", root, "Independent", false)?;
        assert!(new);
        assert_eq!(
            store
                .publish_project_clone("clone", root, REMOTE)
                .unwrap_err()
                .to_string(),
            "directory_exists"
        );
        assert!(matches!(
            store.reserve_project_clone("clone", root, REMOTE)?,
            DirectoryClaim::Failed(code) if code == "directory_exists"
        ));
        assert_eq!(store.projects()?, [existing]);
        assert!(store.workspaces(false)?.is_empty());
        Ok(())
    }
}
