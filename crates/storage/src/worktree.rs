//! Reserve and publish managed checkout identities around Git side effects.
use super::*;

impl Store {
    /// Enumerate host-created worktrees, including archived registrations which can return to service.
    pub fn managed_worktree_registrations(&self) -> Result<Vec<(Workspace, String)>> {
        const LIMIT: usize = 1024;
        let mut query = self.0.prepare(
            "SELECT w.*, p.root AS repository FROM workspaces w JOIN projects p ON p.id=w.project_id
            WHERE w.kind='worktree' AND w.id IN (SELECT resource_id FROM operations WHERE phase='created')
            ORDER BY w.id LIMIT ?1",
        )?;
        let entries = query
            .query_map([(LIMIT + 1) as i64], |row| {
                Ok((records::workspace(row)?, row.get("repository")?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(
            entries.len() <= LIMIT,
            "too many managed worktree registrations to verify"
        );
        Ok(entries)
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

    /// A checkout may have several workspace descriptors sharing its branch.
    pub fn update_checkout_branch(&mut self, cwd: &str, branch: &str) -> Result<Vec<String>> {
        let tx = self.0.transaction()?;
        let ids=tx.prepare("UPDATE workspaces SET metadata=json_set(metadata,'$.branch',?2), name=CASE WHEN kind='worktree' AND json_extract(metadata,'$.title') IS NULL THEN ?2 ELSE name END WHERE cwd=?1 AND archived=0 AND kind IN ('worktree','local_checkout','checkout') RETURNING id")?
            .query_map(params![cwd,branch],|row|row.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(ids)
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

pub(super) fn reserve_worktree(
    tx: &Transaction<'_>,
    kind: &str,
    key: &str,
    body: &Value,
    requested: Option<&str>,
) -> Result<String> {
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
    }
    Ok(resource)
}

fn ensure_worktree_id(id: &str) -> Result<()> {
    ensure!(
        id.strip_prefix("wks_").is_some_and(|s| s.len() == 16
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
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
