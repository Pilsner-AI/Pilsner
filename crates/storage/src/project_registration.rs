//! Idempotent database-only project registration and local workspace selection.
use super::{
    Project, Result, Store, Transaction, Workspace, ensure, params, receipt, records,
    register_project,
};
use anyhow::Context;
use rusqlite::TransactionBehavior;
use serde_json::json;

const ADD: &str = "project_add";
const OPEN: &str = "project_open";

impl Store {
    /// Register the project without opening or creating a workspace.
    pub fn add_project(
        &mut self,
        key: &str,
        root: &str,
        name: &str,
        git: bool,
    ) -> Result<(Project, bool)> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (saved, fresh) = receipt(&tx, ADD, key, &json!([root, name, git]), "prj")?;
        let result = if fresh {
            let (project, new) = register_project(&tx, root, name, git)?;
            complete(&tx, ADD, key, &project.id)?;
            (project, new)
        } else {
            (project_by_id(&tx, &saved)?, false)
        };
        tx.commit()?;
        Ok(result)
    }

    /// Open one exact, active local checkout, or create it in the same commit.
    pub fn open_project(
        &mut self,
        key: &str,
        root: &str,
        name: &str,
        git: bool,
    ) -> Result<(Workspace, Project, bool)> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (saved, fresh) = receipt(&tx, OPEN, key, &json!([root, name, git]), "ws")?;
        let result = if fresh {
            let (project, new) = register_project(&tx, root, name, git)?;
            let workspace = match local_workspace(&tx, &project.id, root)? {
                Some(workspace) => workspace,
                None => {
                    let kind = if git { "local_checkout" } else { "directory" };
                    tx.execute(
                        "INSERT INTO workspaces(id,project_id,name,cwd,kind) VALUES(?1,?2,?3,?4,?5)",
                        params![saved, project.id, name, root, kind],
                    )?;
                    workspace_by_id(&tx, &saved)?
                }
            };
            complete(&tx, OPEN, key, &workspace.id)?;
            (workspace, project, new)
        } else {
            let workspace = workspace_by_id(&tx, &saved)?;
            ensure!(!workspace.archived, "workspace is archived");
            let project = project_by_id(&tx, &workspace.project_id)?;
            (workspace, project, false)
        };
        tx.commit()?;
        Ok(result)
    }
}

fn project_by_id(tx: &Transaction<'_>, id: &str) -> Result<Project> {
    tx.query_row("SELECT * FROM projects WHERE id=?1", [id], records::project)
        .context("project receipt target not found")
}

fn workspace_by_id(tx: &Transaction<'_>, id: &str) -> Result<Workspace> {
    tx.query_row(
        "SELECT * FROM workspaces WHERE id=?1",
        [id],
        records::workspace,
    )
    .context("workspace receipt target not found")
}

fn complete(tx: &Transaction<'_>, kind: &str, key: &str, resource: &str) -> Result<()> {
    ensure!(
        tx.execute(
            "UPDATE operations SET resource_id=?3,phase='created' WHERE kind=?1 AND key=?2",
            params![kind, key, resource],
        )? == 1,
        "missing project receipt"
    );
    Ok(())
}

fn local_workspace(tx: &Transaction<'_>, project: &str, root: &str) -> Result<Option<Workspace>> {
    let mut statement = tx.prepare(
        "SELECT w.* FROM workspaces w
         WHERE w.project_id=?1 AND w.cwd=?2 AND w.kind IN ('directory','local_checkout')
         AND NOT EXISTS (SELECT 1 FROM scheduled_workspaces s WHERE s.workspace_id=w.id)
         ORDER BY w.archived,w.id LIMIT 2",
    )?;
    let mut rows = statement.query_map(params![project, root], records::workspace)?;
    let Some(workspace) = rows.next().transpose()? else {
        return Ok(None);
    };
    ensure!(!workspace.archived, "matching workspaces are archived");
    ensure!(
        rows.next().transpose()?.is_none_or(|other| other.archived),
        "more than one active workspace matches the project root"
    );
    Ok(Some(workspace))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, sync::Barrier};

    fn add_workspace(
        store: &mut Store,
        project: &str,
        cwd: &str,
        kind: &str,
        archived: bool,
    ) -> Result<String> {
        let workspace = pilsner_domain::id("ws");
        store.0.execute(
            "INSERT INTO workspaces(id,project_id,name,cwd,kind,archived) VALUES(?1,?2,'fixture',?3,?4,?5)",
            params![workspace, project, cwd, kind, archived],
        )?;
        Ok(workspace)
    }

    #[test]
    fn add_and_open_keep_durable_receipts_and_reject_changed_inputs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("db");
        let root = temp.path().to_str().context("fixture path")?;
        let mut store = Store::open(&db)?;
        let (added, new) = store.add_project("add", root, "project", true)?;
        assert!(new);
        assert!(store.workspaces(false)?.is_empty());
        let (workspace, project, new) = store.open_project("open", root, "project", true)?;
        assert!(!new);
        assert_eq!(project, added);
        assert_eq!(workspace.kind, "local_checkout");
        drop(store);

        let mut store = Store::open(&db)?;
        assert_eq!(
            store.add_project("add", root, "project", true)?,
            (project.clone(), false)
        );
        assert_eq!(
            store.open_project("open", root, "project", true)?,
            (workspace.clone(), project.clone(), false)
        );
        assert_eq!(
            store.open_project("unrelated-key", root, "new name", false)?,
            (workspace, project, false)
        );
        let error = store.add_project("add", root, "changed", true).unwrap_err();
        assert!(error.to_string().contains("different input"));
        let error = store
            .open_project("open", root, "project", false)
            .unwrap_err();
        assert!(error.to_string().contains("different input"));
        assert_eq!(store.projects()?.len(), 1);
        assert_eq!(store.workspaces(false)?.len(), 1);
        Ok(())
    }

    #[test]
    fn open_skips_scheduled_or_nonlocal_workspaces_and_rejects_archived_or_ambiguous_targets()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().to_str().context("fixture path")?;
        let mut store = Store::open(&temp.path().join("db"))?;
        let (project, _) = store.add_project("add", root, "project", false)?;
        let project = project.id;
        let source = add_workspace(&mut store, &project, "/fixture/other", "directory", false)?;
        let scheduled = add_workspace(&mut store, &project, root, "directory", false)?;
        store.0.execute(
            "INSERT INTO scheduled_workspaces(workspace_id,source_id,run_key,archive_on_finish) VALUES(?1,?2,'run',0)",
            params![scheduled,source],
        )?;
        add_workspace(&mut store, &project, root, "worktree", false)?;

        let archived = add_workspace(&mut store, &project, root, "directory", true)?;
        assert!(
            store
                .open_project("open", root, "project", false)
                .unwrap_err()
                .to_string()
                .contains("archived")
        );
        let active = add_workspace(&mut store, &project, root, "directory", false)?;
        let (workspace, _, _) = store.open_project("open", root, "project", false)?;
        assert_eq!(workspace.id, active);
        let duplicate = add_workspace(&mut store, &project, root, "directory", false)?;
        assert!(
            store
                .open_project("ambiguous", root, "project", false)
                .unwrap_err()
                .to_string()
                .contains("more than one")
        );
        store
            .0
            .execute("UPDATE workspaces SET archived=1 WHERE id=?1", [&active])?;
        assert!(
            store
                .open_project("open", root, "project", false)
                .unwrap_err()
                .to_string()
                .contains("archived")
        );
        assert_eq!(
            store
                .open_project("ambiguous", root, "project", false)?
                .0
                .id,
            duplicate
        );
        assert!(store.workspace(&archived)?.archived);
        Ok(())
    }

    #[test]
    fn concurrent_open_calls_choose_one_workspace_and_one_new_project() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("db");
        let root = temp.path().to_str().context("fixture path")?;
        drop(Store::open(&db)?);
        let barrier = Barrier::new(4);
        let results = std::thread::scope(|scope| {
            let threads = ["same", "same", "other", "another"].map(|key| {
                let db: &Path = &db;
                let barrier = &barrier;
                scope.spawn(move || {
                    let opened = Store::open(db);
                    barrier.wait();
                    opened?.open_project(key, root, "project", false)
                })
            });
            threads
                .map(|handle| handle.join().unwrap())
                .into_iter()
                .collect::<Result<Vec<_>>>()
        })?;
        assert_eq!(
            results.iter().filter(|(_, _, inserted)| *inserted).count(),
            1
        );
        for (workspace, project, _) in &results {
            assert_eq!(workspace, &results[0].0);
            assert_eq!(project, &results[0].1);
        }
        assert_eq!(Store::open(&db)?.workspaces(false)?.len(), 1);
        Ok(())
    }
}
