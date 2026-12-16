//! Persist intent before mkdir. Never adopt a directory after an uncertain exit.
use super::*;
use rusqlite::TransactionBehavior;
const KIND: &str = "project_directory";

#[derive(Debug)]
pub enum DirectoryClaim {
    Create,
    Published(Project),
    Failed(String),
    Uncertain,
}

impl Store {
    pub fn reserve_project_directory(&mut self, key: &str, root: &str) -> Result<DirectoryClaim> {
        ensure!(
            Path::new(root).is_absolute(),
            "absolute project root required"
        );
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (resource, new) = receipt(&tx, KIND, key, &Value::String(root.into()), "prj")?;
        let state = if new {
            if tx
                .prepare("SELECT 1 FROM projects WHERE root=?1")?
                .exists([root])?
            {
                tx.execute("UPDATE operations SET phase='failed:directory_exists' WHERE kind=?1 AND key=?2", params![KIND,key])?;
                DirectoryClaim::Failed("directory_exists".into())
            } else {
                DirectoryClaim::Create
            }
        } else {
            let phase: String = tx.query_row(
                "SELECT phase FROM operations WHERE kind=?1 AND key=?2",
                params![KIND, key],
                |row| row.get(0),
            )?;
            match phase.as_str() {
                "created" => DirectoryClaim::Published(tx.query_row(
                    "SELECT * FROM projects WHERE id=?1 AND root=?2",
                    params![resource, root],
                    records::project,
                )?),
                "accepted" => DirectoryClaim::Uncertain,
                _ => DirectoryClaim::Failed(
                    phase
                        .strip_prefix("failed:")
                        .context("invalid directory receipt")?
                        .into(),
                ),
            }
        };
        tx.commit()?;
        Ok(state)
    }

    pub fn fail_project_directory(&mut self, key: &str, reason: &str) -> Result<()> {
        ensure!(
            matches!(
                reason,
                "directory_exists"
                    | "permission_denied"
                    | "parent_directory_not_found"
                    | "filesystem_error"
            ),
            "invalid failure code"
        );
        ensure!(
            self.0.execute(
                "UPDATE operations SET phase=?3 WHERE kind=?1 AND key=?2 AND phase='accepted'",
                params![KIND, key, format!("failed:{reason}")],
            )? == 1,
            "directory reservation unavailable"
        );
        Ok(())
    }

    pub fn publish_project_directory(&mut self, key: &str, root: &str) -> Result<Project> {
        let name = Path::new(root)
            .file_name()
            .and_then(|n| n.to_str())
            .context("invalid directory name")?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (id, new) = receipt(&tx, KIND, key, &Value::String(root.into()), "prj")?;
        ensure!(!new, "directory reservation missing");
        ensure!(
            tx.prepare("SELECT 1 FROM operations WHERE kind=?1 AND key=?2 AND phase='accepted'",)?
                .exists(params![KIND, key])?,
            "directory reservation unavailable"
        );
        // A second add/open may register the exact path after the caller's
        // successful mkdir. Preserve that registration rather than strand
        // the acknowledged mkdir's receipt. Only publication can do this.
        tx.execute(
            "INSERT INTO projects(id,name,root,kind) VALUES(?1,?2,?3,'directory')
             ON CONFLICT(root) DO NOTHING",
            params![id, name, root],
        )?;
        let project = tx.query_row(
            "SELECT * FROM projects WHERE root=?1",
            [root],
            records::project,
        )?;
        tx.execute(
            "UPDATE operations SET resource_id=?3,phase='created' WHERE kind=?1 AND key=?2",
            params![KIND, key, project.id],
        )?;
        tx.commit()?;
        Ok(project)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_reuses_a_concurrent_registration_but_uncertain_replay_does_not() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("host.db");
        let dir = temp.path().join("same");
        let root = dir.to_str().context("fixture path")?;
        let mut creator = Store::open(&db)?;
        assert!(matches!(
            creator.reserve_project_directory("create", root)?,
            DirectoryClaim::Create
        ));
        std::fs::create_dir(&dir)?;
        let mut other = Store::open(&db)?;
        let (workspace, project, _) = other.open_project("open", root, "existing choice", true)?;
        assert!(matches!(
            creator.reserve_project_directory("create", root)?,
            DirectoryClaim::Uncertain
        ));
        assert_eq!(creator.publish_project_directory("create", root)?, project);
        assert!(
            matches!(other.reserve_project_directory("create", root)?, DirectoryClaim::Published(p) if p == project)
        );
        assert_eq!(other.workspaces(false)?, [workspace]);
        assert_eq!(other.projects()?, [project]);
        Ok(())
    }

    #[test]
    fn restart_preserves_success_refusal_and_unconfirmed_mkdir() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("host.db");
        let path = |name| temp.path().join(name).to_str().unwrap().to_owned();
        let mut store = Store::open(&db)?;
        for key in ["done", "collision", "interrupted"] {
            assert!(matches!(
                store.reserve_project_directory(key, &path(key))?,
                DirectoryClaim::Create
            ));
        }
        assert!(
            store
                .publish_project_directory("done", &path("other"))
                .is_err()
        );
        let project = store.publish_project_directory("done", &path("done"))?;
        store.fail_project_directory("collision", "directory_exists")?;
        std::fs::create_dir(path("interrupted"))?;
        drop(store);
        let mut store = Store::open(&db)?;
        assert!(
            matches!(store.reserve_project_directory("done",&path("done"))?, DirectoryClaim::Published(p) if p.id==project.id)
        );
        assert!(
            store
                .reserve_project_directory("done", &path("other"))
                .is_err()
        );
        assert!(
            matches!(store.reserve_project_directory("collision",&path("collision"))?, DirectoryClaim::Failed(code) if code=="directory_exists")
        );
        assert!(matches!(
            store.reserve_project_directory("interrupted", &path("interrupted"))?,
            DirectoryClaim::Uncertain
        ));
        assert!(
            store
                .publish_project_directory("collision", &path("collision"))
                .is_err()
        );
        assert_eq!(store.projects()?.len(), 1);
        assert!(store.workspaces(false)?.is_empty());
        Ok(())
    }
}
