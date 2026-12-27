//! Idempotent database-only project registration and local workspace selection.
use super::{
    Project, Result, Store, Transaction, Workspace, ensure, params, receipt, records,
    register_project,
};
use anyhow::Context;
use rusqlite::{OptionalExtension, TransactionBehavior};
use serde_json::json;
use sha2::{Digest, Sha256};

const ADD: &str = "project_add";
const OPEN: &str = "project_open";
const RETIRE: &str = "project_retire";

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectRemovalPlan {
    pub workspaces: Vec<String>,
    pub agents: Vec<String>,
    pub running: Vec<(String, String)>,
    pub terminals: Vec<String>,
}

impl Store {
    pub fn project_removal_plan(&self, id: &str) -> Result<ProjectRemovalPlan> {
        project_removal_plan(&self.0, id)
    }

    pub fn project_removal_receipt(
        &self,
        key: &str,
        id: &str,
        plan: &ProjectRemovalPlan,
    ) -> Result<bool> {
        let existing = self
            .0
            .query_row(
                "SELECT resource_id,digest,phase FROM operations WHERE kind=?1 AND key=?2",
                params![RETIRE, key],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((resource, digest, phase)) = existing else {
            return Ok(false);
        };
        ensure!(
            resource == id
                && phase == "removed"
                && digest == Sha256::digest(serde_json::to_vec(&json!([id, plan]))?).as_slice(),
            "operation key already used for different input"
        );
        Ok(true)
    }

    pub fn retire_project(
        &mut self,
        key: &str,
        id: &str,
        plan: &ProjectRemovalPlan,
        mut authorize: impl FnMut(&str, Option<&str>) -> Result<()>,
    ) -> Result<Vec<(String, Vec<String>)>> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (_, fresh) = receipt(&tx, RETIRE, key, &json!([id, plan]), "prj")?;
        if !fresh {
            return Ok(Vec::new());
        }
        let current = project_removal_plan(&tx, id)?;
        ensure!(
            current.workspaces == plan.workspaces
                && current.agents == plan.agents
                && current.running.is_empty(),
            "project contents changed; review them before removing"
        );
        ensure!(
            !tx.prepare(
                "SELECT 1 FROM operations WHERE
                 (kind IN ('project_clone','project_directory') AND phase='accepted')
                 OR (kind IN ('workspace','scheduled_workspace') AND phase='reserved')",
            )?
            .exists([])?,
            "project creation or checkout setup is unsettled"
        );
        let mut archived = Vec::new();
        for workspace in current.workspaces {
            authorize(&workspace, None)?;
            let agents = super::workspace_actions::archive_candidates(&tx, &workspace)?;
            for agent in &agents {
                authorize(&workspace, Some(agent))?;
            }
            super::workspace_actions::archive_workspace_agents(&tx, &workspace, &agents)?;
            archived.push((workspace, agents));
        }
        tx.execute(
            "UPDATE projects SET archived_registration=1 WHERE id=?1",
            [id],
        )?;
        tx.execute(
            "UPDATE operations SET resource_id=?3,phase='removed' WHERE kind=?1 AND key=?2",
            params![RETIRE, key, id],
        )?;
        tx.commit()?;
        Ok(archived)
    }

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
        let (saved, fresh) = registration_receipt(&tx, ADD, key, root, name, "prj")?;
        let result = if fresh {
            let (project, new) = register_project(&tx, root, name, git)?;
            complete(&tx, ADD, key, &project.id)?;
            (project, new)
        } else {
            (project_by_id(&tx, &saved)?, false)
        };
        let (project, new) = result;
        let project = refresh_project_kind(&tx, project, git)?;
        tx.commit()?;
        Ok((project, new))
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
        let (saved, fresh) = registration_receipt(&tx, OPEN, key, root, name, "ws")?;
        let result = if fresh {
            let (project, new) = register_project(&tx, root, name, git)?;
            let workspace = match local_workspace(&tx, &project.id, root)? {
                Some(workspace) => workspace,
                None => {
                    let kind = if git { "local_checkout" } else { "directory" };
                    tx.execute(
                        crate::INSERT_WORKSPACE,
                        params![saved, project.id, name, root, kind, false, "{}"],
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
        let (mut workspace, project, new) = result;
        let project = refresh_project_kind(&tx, project, git)?;
        if git && workspace.kind == "directory" {
            tx.execute(
                "UPDATE workspaces SET kind='local_checkout' WHERE id=?1",
                [&workspace.id],
            )?;
            workspace.kind = "local_checkout".into();
        }
        tx.commit()?;
        Ok((workspace, project, new))
    }
}

fn project_removal_plan(db: &rusqlite::Connection, id: &str) -> Result<ProjectRemovalPlan> {
    ensure!(
        db.prepare("SELECT 1 FROM projects WHERE id=?1 AND archived_registration=0")?
            .exists([id])?,
        "project not found"
    );
    let workspaces = db
        .prepare(
            "SELECT id FROM workspaces WHERE project_id=?1 AND archived=0 ORDER BY id LIMIT 65",
        )?
        .query_map([id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        workspaces.len() <= 64,
        "project contains too many workspaces"
    );
    let mut query = db.prepare(
        "SELECT a.id,a.status,a.internal,(SELECT q.id FROM queue q
           WHERE q.agent_id=a.id AND q.dispatch='started')
         FROM agents a JOIN workspaces w ON w.id=a.workspace_id
         WHERE w.project_id=?1 AND w.archived=0 AND a.archived=0 ORDER BY a.id LIMIT 257",
    )?;
    let mut rows = query.query([id])?;
    let mut agents = Vec::new();
    let mut running = Vec::new();
    let mut scanned = 0;
    while let Some(row) = rows.next()? {
        // Internal agents count toward the query limit even when not shown in the preview.
        scanned += 1;
        ensure!(scanned <= 256, "project contains too many agents");
        let status: String = row.get(1)?;
        let internal: bool = row.get(2)?;
        ensure!(
            status != "initializing",
            "project contains a starting agent"
        );
        if internal {
            ensure!(
                status != "running",
                "project contains active background work"
            );
            continue;
        }
        let agent: String = row.get(0)?;
        if status == "running" {
            let turn: Option<String> = row.get(3)?;
            running.push((agent.clone(), turn.context("active turn has not started")?));
        }
        agents.push(agent);
    }
    Ok(ProjectRemovalPlan {
        workspaces,
        agents,
        running,
        terminals: Vec::new(),
    })
}

impl Store {
    pub fn registered_project(&self, id: &str) -> Result<Option<Project>> {
        Ok(self
            .0
            .query_row(
                "SELECT * FROM projects WHERE id=?1 AND archived_registration=0",
                [id],
                records::project,
            )
            .optional()?)
    }

    /// Remove only a registration with no workspaces. Keep creation receipts
    /// pointing at the original ID so retries cannot re-register the same path.
    pub fn delete_empty_project(&mut self, key: &str, id: &str) -> Result<bool> {
        const DELETE: &str = "project_delete";
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (resource, fresh) = receipt(&tx, DELETE, key, &json!(id), "prj")?;
        if !fresh {
            ensure!(resource == id, "invalid project deletion receipt");
            tx.commit()?;
            return Ok(false);
        }
        project_by_id(&tx, id).context("project not found")?;
        // Every supported schedule target belongs to a workspace (directly
        // or through an agent). Archived workspaces continue to own history.
        ensure!(
            !tx.prepare("SELECT 1 FROM workspaces WHERE project_id=?1")?
                .exists([id])?,
            "project still has workspaces or workspace-linked automation"
        );
        // Accepted clone and directory receipts carry only an input digest.
        // Without a trustworthy root, any unsettled reservation can conflict.
        ensure!(
            !tx.prepare(
                "SELECT 1 FROM operations WHERE
                 (kind IN ('project_clone','project_directory') AND phase='accepted')
                 OR (kind IN ('workspace','scheduled_workspace') AND phase='reserved')"
            )?
            .exists([])?,
            "project creation or checkout setup is unsettled"
        );
        ensure!(
            tx.execute("DELETE FROM projects WHERE id=?1", [id])? == 1,
            "project not found"
        );
        ensure!(
            tx.execute(
                "UPDATE operations SET resource_id=?3,phase='removed' WHERE kind=?1 AND key=?2",
                params![DELETE, key, id],
            )? == 1,
            "missing project deletion receipt"
        );
        tx.commit()?;
        Ok(true)
    }
}

fn registration_receipt(
    tx: &Transaction<'_>,
    kind: &str,
    key: &str,
    root: &str,
    name: &str,
    prefix: &str,
) -> Result<(String, bool)> {
    ensure!(!key.is_empty() && key.len() <= 256, "invalid operation key");
    let body = json!([root, name]);
    let existing = tx
        .query_row(
            "SELECT digest,resource_id FROM operations WHERE kind=?1 AND key=?2",
            params![kind, key],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((saved, resource)) = existing {
        let digest = |body| -> Result<_> { Ok(Sha256::digest(serde_json::to_vec(&body)?)) };
        // The old format included Git kind, which comes from disk and may change
        // independently of the request. Only accept old digests for the same root/name.
        ensure!(
            saved == digest(body)?.as_slice()
                || saved == digest(json!([root, name, false]))?.as_slice()
                || saved == digest(json!([root, name, true]))?.as_slice(),
            "operation key already used for different input"
        );
        return Ok((resource, false));
    }
    receipt(tx, kind, key, &body, prefix)
}

fn refresh_project_kind(tx: &Transaction<'_>, mut project: Project, git: bool) -> Result<Project> {
    if git && project.kind == "directory" {
        tx.execute("UPDATE projects SET kind='git' WHERE id=?1", [&project.id])?;
        project.kind = "git".into();
    }
    Ok(project)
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
    fn deleting_empty_project_preserves_files_and_prevents_creation_receipt_rebinding() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("host.db");
        let dir = temp.path().join("checkout");
        std::fs::create_dir_all(dir.join(".git"))?;
        std::fs::write(dir.join("keep.txt"), "fixture")?;
        let root = dir.to_str().context("fixture root")?;

        let mut store = Store::open(&db)?;
        assert!(matches!(
            store.reserve_project_directory("mkdir", root)?,
            crate::DirectoryClaim::Create
        ));
        let project = store.publish_project_directory("mkdir", root)?;
        assert_eq!(
            store.add_project("create", root, "checkout", true)?.0.id,
            project.id
        );
        store.delete_empty_project("delete", &project.id)?;
        assert!(store.projects()?.is_empty());
        assert!(store.add_project("create", root, "checkout", true).is_err());
        assert!(store.reserve_project_directory("mkdir", root).is_err());
        drop(store);

        let mut store = Store::open(&db)?;
        let replacement = store.add_project("replacement", root, "checkout", true)?.0;
        assert_ne!(project.id, replacement.id);
        store.delete_empty_project("delete", &project.id)?;
        assert!(
            store
                .delete_empty_project("delete", &replacement.id)
                .is_err()
        );
        assert!(store.add_project("create", root, "checkout", true).is_err());
        assert!(store.reserve_project_directory("mkdir", root).is_err());
        assert_eq!(store.projects()?, [replacement]);
        assert_eq!(std::fs::read_to_string(dir.join("keep.txt"))?, "fixture");
        assert!(dir.join(".git").is_dir());
        Ok(())
    }

    #[test]
    fn deletion_refuses_unsettled_setup_and_all_workspace_dependencies() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("checkout");
        let path = root.to_str().context("fixture root")?;
        let mut store = Store::open(&temp.path().join("host.db"))?;
        let remote = "https://example.invalid/demo/synthetic.git";
        assert!(matches!(
            store.reserve_project_clone("clone", path, remote)?,
            crate::DirectoryClaim::Create
        ));
        let project = store.add_project("existing", path, "checkout", true)?.0;
        assert!(
            store
                .delete_empty_project("same-attempt", &project.id)
                .unwrap_err()
                .to_string()
                .contains("unsettled")
        );
        store.fail_project_clone("clone", "directory_exists")?;
        store.reserve_worktree("reserved-worktree", &json!({"projectId":project.id}), None)?;
        assert!(
            store
                .delete_empty_project("same-attempt", &project.id)
                .unwrap_err()
                .to_string()
                .contains("unsettled")
        );
        store.0.execute(
            "UPDATE operations SET phase='failed:fixture' WHERE key='reserved-worktree'",
            [],
        )?;
        let _workspace = add_workspace(&mut store, &project.id, path, "local_checkout", true)?;
        assert!(
            store
                .delete_empty_project("same-attempt", &project.id)
                .unwrap_err()
                .to_string()
                .contains("workspaces")
        );
        assert_eq!(store.project(&project.id)?, project);
        assert_eq!(store.workspaces(true)?.len(), 1);
        let count: i64 = store.0.query_row(
            "SELECT COUNT(*) FROM operations WHERE kind='project_delete'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(count, 0);
        Ok(())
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
            .open_project("open", root, "changed", false)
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
    fn git_discovery_upgrades_existing_rows_and_legacy_receipts_still_replay() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = temp.path().join("db");
        let root = temp.path().to_str().context("fixture path")?;
        let mut store = Store::open(&db)?;
        let (workspace, project, _) = store.open_project("open", root, "project", false)?;
        store.add_project("add", root, "project", false)?;
        assert_eq!(project.kind, "directory");
        assert_eq!(workspace.kind, "directory");
        // Model receipts published by the pre-upgrade implementation.
        let digest = Sha256::digest(serde_json::to_vec(&json!([root, "project", false]))?);
        store.0.execute(
            "UPDATE operations SET digest=?1 WHERE kind IN (?2,?3)",
            params![digest.as_slice(), ADD, OPEN],
        )?;
        drop(store);
        let mut store = Store::open(&db)?;
        assert!(store.add_project("add", root, "other", true).is_err());
        let (upgraded, new) = store.add_project("add", root, "project", true)?;
        assert!(!new);
        assert_eq!(upgraded.id, project.id);
        assert_eq!(upgraded.kind, "git");
        let (reused, again, new) = store.open_project("open", root, "project", true)?;
        assert!(!new);
        assert_eq!(again, upgraded);
        assert_eq!(reused.id, workspace.id);
        assert_eq!(reused.kind, "local_checkout");
        let (replayed, unchanged, _) = store.open_project("open", root, "project", false)?;
        assert_eq!(replayed, reused);
        assert_eq!(unchanged, upgraded);
        assert_eq!(
            store.open_project("fresh", root, "project", true)?.0,
            reused
        );
        assert_eq!(store.workspaces(false)?.len(), 1);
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
