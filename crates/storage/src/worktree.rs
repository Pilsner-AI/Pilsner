//! Reserve and publish managed checkout identities around Git side effects.
use super::*;

impl Store {
    /// Only the journal owner updates this projection; unrelated workspace edits survive.
    pub fn project_setup_state(&mut self, workspace: &Workspace, state: &str) -> Result<()> {
        ensure!(
            matches!(state, "running" | "completed" | "failed"),
            "invalid setup state"
        );
        let changed = self.0.execute(
            "UPDATE workspaces SET metadata=json_set(metadata,'$.setupStatus',?4,
                '$.updatedAt',strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             WHERE id=?1 AND project_id=?2 AND cwd=?3 AND kind='worktree' AND archived=0",
            params![workspace.id, workspace.project_id, workspace.cwd, state],
        )?;
        ensure!(changed == 1, "managed worktree unavailable");
        Ok(())
    }

    pub fn setup_source_workspace(&self, project: &Project) -> Result<String> {
        self.0
            .query_row(
                "SELECT id FROM workspaces WHERE project_id=?1 AND cwd=?2 AND archived=0
             AND kind!='worktree' ORDER BY id LIMIT 1",
                params![project.id, project.root],
                |r| r.get(0),
            )
            .context("active source checkout not found")
    }

    /// Only worktrees interrupted between journal reservation and projection need recovery.
    pub fn pending_worktree_setups(&self) -> Result<Vec<Workspace>> {
        let mut query = self.0.prepare(
            "SELECT * FROM workspaces WHERE kind='worktree' AND archived=0
             AND json_extract(metadata,'$.setupStatus')='running'",
        )?;
        Ok(query
            .query_map([], records::workspace)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Stream published registrations, including archived worktrees which can be restored.
    pub fn visit_managed_worktrees(
        &self,
        mut visit: impl FnMut(Workspace, String) -> Result<()>,
    ) -> Result<()> {
        let mut query = self.0.prepare(
            "SELECT w.id,w.project_id,w.name,w.cwd,w.kind,w.archived,w.background,p.root
             FROM operations o JOIN workspaces w ON w.id=o.resource_id
             JOIN projects p ON p.id=w.project_id
             WHERE o.phase='created' AND o.kind IN ('workspace','scheduled_workspace')
             AND w.kind='worktree'",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            visit(records::workspace(row)?, row.get(7)?)?;
        }
        Ok(())
    }

    /// Resolve one repository without loading workspace metadata or agent histories.
    pub fn worktree_project(&self, cwd: &str) -> Result<Project> {
        let mut stmt = self.0.prepare(
            "SELECT p.* FROM projects p WHERE p.kind='git' AND (p.root=?1 OR EXISTS (
              SELECT 1 FROM workspaces w WHERE w.project_id=p.id AND w.cwd=?1
                AND w.kind='worktree' AND w.archived=0)) LIMIT 2",
        )?;
        let mut rows = stmt.query_map([cwd], records::project)?;
        let project = rows
            .next()
            .transpose()?
            .context("register the repository before managing worktrees")?;
        ensure!(
            rows.next().transpose()?.is_none(),
            "ambiguous worktree project"
        );
        Ok(project)
    }

    /// An archive retry can see its original row, never other retired worktrees.
    pub fn project_worktrees(
        &self,
        project: &str,
        scope: Option<&str>,
        replay: Option<&str>,
    ) -> Result<Vec<(Workspace, Option<String>)>> {
        let mut stmt = self.0.prepare(
            "SELECT w.*, (SELECT substr(a.id,1,7) FROM agents a
              WHERE a.workspace_id=w.id AND a.internal=0
              ORDER BY a.archived, a.updated DESC, a.id LIMIT 1) AS agent_prefix
             FROM workspaces w WHERE w.project_id=?1 AND w.kind='worktree'
             AND (?2 IS NULL OR w.id=?2) AND (w.archived=0 OR w.id=?3)
             ORDER BY w.cwd,w.id",
        )?;
        Ok(stmt
            .query_map(params![project, scope, replay], |r| {
                Ok((records::workspace(r)?, r.get("agent_prefix")?))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn active_checkout_ids(&self, project: &str, cwd: &str) -> Result<Vec<String>> {
        let mut query = self.0.prepare(
            "SELECT id FROM workspaces WHERE project_id=?1 AND cwd=?2 AND archived=0 ORDER BY id",
        )?;
        Ok(query
            .query_map(params![project, cwd], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// A checkout may have several workspace descriptors sharing its branch.
    pub fn update_checkout_branch(&mut self, cwd: &str, branch: &str) -> Result<Vec<String>> {
        let tx = self.0.transaction()?;
        let ids=tx.prepare("UPDATE workspaces SET metadata=json_set(metadata,'$.branch',?2), name=CASE WHEN kind='worktree' AND json_extract(metadata,'$.title') IS NULL THEN ?2 ELSE name END WHERE cwd=?1 AND archived=0 AND kind IN ('worktree','local_checkout','checkout') RETURNING id")?
            .query_map(params![cwd,branch],|row|row.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(ids)
    }

    /// Persist a resolved Git base without changing checkout contents or other metadata.
    pub fn update_checkout_base(&mut self, target: &Workspace, exact: &str) -> Result<Vec<String>> {
        ensure!(exact_checkout_base(exact), "invalid exact checkout base");
        ensure!(
            target.kind == "worktree" && !target.archived,
            "managed worktree unavailable"
        );
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            tx.prepare(
                "SELECT 1 FROM workspaces WHERE id=?1 AND project_id=?2 AND cwd=?3
                 AND kind='worktree' AND archived=0"
            )?
            .exists(params![target.id, target.project_id, target.cwd])?,
            "managed worktree unavailable"
        );
        ensure!(
            !tx.prepare(
                "SELECT 1 FROM workspaces WHERE project_id=?1 AND cwd=?2
                 AND kind='worktree' AND archived=0 AND json_type(metadata)!='object'"
            )?
            .exists(params![target.project_id, target.cwd])?,
            "invalid managed worktree metadata"
        );
        let mut ids = tx
            .prepare(
                "UPDATE workspaces SET metadata=json_set(metadata,'$.baseBranch',?3,
                 '$.updatedAt',strftime('%Y-%m-%dT%H:%M:%fZ','now'))
                 WHERE project_id=?1 AND cwd=?2 AND kind='worktree' AND archived=0 RETURNING id",
            )?
            .query_map(params![target.project_id, target.cwd, exact], |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        tx.commit()?;
        ids.sort_unstable();
        Ok(ids)
    }

    pub fn checkout_base(&self, workspace_id: &str) -> Result<Option<String>> {
        self.0
            .query_row(
                "SELECT json_extract(metadata,'$.baseBranch') FROM workspaces
                 WHERE id=?1 AND kind='worktree' AND archived=0
                 AND json_type(metadata,'$.baseBranch')='text'",
                [workspace_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn reserve_worktree(
        &mut self,
        key: &str,
        body: &Value,
        requested: Option<&str>,
    ) -> Result<String> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let resource = reserve_worktree(&tx, "workspace", key, body, requested)?;
        tx.commit()?;
        Ok(resource)
    }

    /// Complete the reservation and publish the descriptor atomically. An
    /// already-published retry must preserve subsequent renames and archival.
    pub fn publish_worktree(
        &mut self,
        key: &str,
        ws: Workspace,
        metadata: &Value,
    ) -> Result<Workspace> {
        let tx = self.0.transaction()?;
        match worktree_phase(&tx, "workspace", key, &ws.id)?.as_str() {
            "reserved" => insert_worktree(&tx, "workspace", key, &ws, metadata)?,
            "created" => (),
            _ => anyhow::bail!("invalid worktree receipt"),
        }
        let workspace = published_worktree(&tx, &ws)?;
        tx.commit()?;
        Ok(workspace)
    }

    pub fn worktree_descriptors(&self) -> Result<std::collections::HashMap<String, Value>> {
        let mut query = self
            .0
            .prepare("SELECT id,metadata FROM workspaces WHERE kind IN ('worktree','local_checkout','checkout') AND archived=0 AND metadata!='{}'")?;
        query
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .map(|row| {
                let (id, fields) = row?;
                Ok((id, serde_json::from_str(&fields)?))
            })
            .collect()
    }
}

fn exact_checkout_base(value: &str) -> bool {
    if matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return true;
    }
    let tail = value
        .strip_prefix("refs/heads/")
        .or_else(|| value.strip_prefix("refs/tags/"))
        .or_else(|| {
            value
                .strip_prefix("refs/remotes/")
                .filter(|tail| tail.contains('/'))
        });
    let Some(tail) = tail else {
        return false;
    };
    value.len() <= 512
        && !tail.ends_with('.')
        && !tail.contains("..")
        && !tail.contains("@{")
        && !tail
            .bytes()
            .any(|b| b.is_ascii_control() || b" ~^:?*[\\".contains(&b))
        && tail
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

pub(super) fn reserve_worktree(
    tx: &Transaction<'_>,
    kind: &str,
    key: &str,
    body: &Value,
    requested: Option<&str>,
) -> Result<String> {
    if let Some(id) = requested {
        ensure_worktree_id(id)?;
    }
    let (mut resource, new) = receipt(tx, kind, key, body, "wks")?;
    if new {
        resource.truncate(20);
        if let Some(id) = requested {
            resource = id.to_owned();
        }
        ensure_worktree_id(&resource)?;
        ensure!(
            !tx.prepare(
                "SELECT 1 FROM workspaces WHERE id=?1
                 UNION ALL SELECT 1 FROM operations WHERE resource_id=?1"
            )?
            .exists([&resource])?,
            "workspace identity already reserved"
        );
        tx.execute(
            "UPDATE operations SET resource_id=?1, phase='reserved' WHERE kind=?2 AND key=?3",
            params![resource, kind, key],
        )?;
    } else {
        ensure_worktree_id(&resource)?;
        ensure!(
            requested.is_none_or(|id| id == resource),
            "operation key already used for different workspace input"
        );
    }
    Ok(resource)
}

fn ensure_worktree_id(id: &str) -> Result<()> {
    ensure!(
        valid_selected_workspace_id(id),
        "invalid worktree workspace identity"
    );
    Ok(())
}

pub(super) fn worktree_phase(
    tx: &Transaction<'_>,
    kind: &str,
    key: &str,
    id: &str,
) -> Result<String> {
    ensure_worktree_id(id)?;
    tx.query_row(
        "SELECT phase FROM operations WHERE kind=?1 AND key=?2 AND resource_id=?3",
        params![kind, key, id],
        |row| row.get(0),
    )
    .context("worktree reservation missing")
}

fn validate_worktree(ws: &Workspace) -> Result<()> {
    ensure!(
        ws.kind == "worktree" && Path::new(&ws.cwd).is_absolute() && !ws.name.trim().is_empty(),
        "invalid managed workspace"
    );
    Ok(())
}

pub(super) fn insert_worktree(
    tx: &Transaction<'_>,
    kind: &str,
    key: &str,
    ws: &Workspace,
    metadata: &Value,
) -> Result<()> {
    validate_worktree(ws)?;
    tx.execute(
        "INSERT INTO workspaces(id,project_id,name,cwd,kind,background,metadata)
         VALUES(?1,?2,?3,?4,'worktree',?5,?6)",
        params![
            ws.id,
            ws.project_id,
            ws.name,
            ws.cwd,
            ws.background,
            metadata.to_string()
        ],
    )?;
    tx.execute(
        "UPDATE operations SET phase='created' WHERE kind=?1 AND key=?2",
        params![kind, key],
    )?;
    Ok(())
}

pub(super) fn published_worktree(tx: &Transaction<'_>, ws: &Workspace) -> Result<Workspace> {
    validate_worktree(ws)?;
    tx.query_row(
        "SELECT * FROM workspaces WHERE id=?1 AND project_id=?2 AND cwd=?3 AND kind='worktree'",
        params![ws.id, ws.project_id, ws.cwd],
        records::workspace,
    )
    .context("worktree identity no longer matches this checkout")
}
