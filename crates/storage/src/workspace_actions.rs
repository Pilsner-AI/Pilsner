//! The MCP archive receipt and the archived agents share a transaction.
use super::*;
use serde_json::json;

const ARCHIVE: &str = "mcp_workspace_archive";

impl Store {
    /// Register a missing project and create its workspace in a single commit.
    /// An explicit project groups directories; it never changes their path.
    pub fn create_local_workspace(
        &mut self,
        key: &str,
        ws: Workspace,
        title: Option<String>,
        metadata: &Value,
        parent: Option<&str>,
        directory_name: &str,
    ) -> Result<(Workspace, bool)> {
        self.create_local_workspace_with_id(
            CreationIdentity {
                key,
                requested: None,
            },
            ws,
            title,
            metadata,
            parent,
            directory_name,
        )
    }

    pub fn create_local_workspace_with_id(
        &mut self,
        identity: CreationIdentity<'_>,
        mut ws: Workspace,
        title: Option<String>,
        metadata: &Value,
        parent: Option<&str>,
        directory_name: &str,
    ) -> Result<(Workspace, bool)> {
        let tx = self.0.transaction()?;
        let mut registered = false;
        if ws.project_id.is_empty() {
            let (project, new) =
                register_project(&tx, &ws.cwd, directory_name, ws.kind == "local_checkout")?;
            ws.project_id = project.id;
            registered = new;
        } else {
            ensure!(
                tx.prepare("SELECT 1 FROM projects WHERE id=?1")?
                    .exists([&ws.project_id])?,
                "project not found"
            );
        }
        let git = ws.kind == "local_checkout";
        // Git initialization can change the inferred kind between a request
        // and its retry. Compare against the kind at initial registration.
        if let Some(kind) = tx
            .query_row(
                "SELECT w.kind FROM operations o JOIN workspaces w ON w.id=o.resource_id
             WHERE o.kind='workspace' AND o.key=?1 AND w.project_id=?2 AND w.cwd=?3
             AND w.kind IN ('directory', 'local_checkout')",
                params![identity.key, ws.project_id, ws.cwd],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            ws.kind = kind;
        }
        let id = write_workspace(&tx, identity, &ws, title, metadata, parent)?;
        if git {
            registered |= tx.execute(
                "UPDATE projects SET kind='git' WHERE id=?1 AND root=?2 AND kind='directory'",
                params![ws.project_id, ws.cwd],
            )? != 0;
        }
        tx.commit()?;
        Ok((self.workspace(&id)?, registered))
    }

    pub fn archived_workspace_for_key(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row(
                "SELECT resource_id FROM operations WHERE kind=?1 AND key=?2",
                params![ARCHIVE, key],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn mcp_archive_receipt(&self, key: &str, workspace: &str) -> Result<Option<Vec<String>>> {
        let existing = self
            .0
            .query_row(
                "SELECT resource_id,phase FROM operations WHERE kind=?1 AND key=?2",
                params![ARCHIVE, key],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        existing
            .map(|(id, agents)| {
                ensure!(
                    id == workspace,
                    "operation key already used for another workspace"
                );
                Ok(serde_json::from_str(&agents)?)
            })
            .transpose()
    }

    pub fn mcp_archive_candidates(&self, workspace: &str) -> Result<Vec<String>> {
        archive_candidates(&self.0, workspace)
    }

    pub fn archive_workspace_with_agents(
        &mut self,
        workspace: &str,
        mut authorize: impl FnMut(&str) -> Result<()>,
    ) -> Result<(Option<String>, Vec<String>)> {
        let tx = self.0.transaction()?;
        let (archived, archived_at) = tx
            .query_row(
                "SELECT archived,archived_at FROM workspaces WHERE id=?1",
                [workspace],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()?
            .context("workspace not found")?;
        if archived {
            return Ok((archived_at, Vec::new()));
        }
        let agents = archive_candidates(&tx, workspace)?;
        for id in &agents {
            authorize(id)?;
        }
        let at = archive_workspace_agents(&tx, workspace, &agents)?;
        tx.commit()?;
        Ok((Some(at), agents))
    }

    pub fn mcp_archive_workspace(
        &mut self,
        key: &str,
        workspace: &str,
        authorized_agents: &[String],
    ) -> Result<Vec<String>> {
        if let Some(agents) = self.mcp_archive_receipt(key, workspace)? {
            return Ok(agents);
        }
        let tx = self.0.transaction()?;
        let candidates = archive_candidates(&tx, workspace)?;
        ensure!(
            candidates == authorized_agents,
            "workspace agents changed; retry"
        );
        archive_workspace_agents(&tx, workspace, &candidates)?;
        let agents = json!(candidates).to_string();
        let digest = Sha256::digest(workspace.as_bytes());
        tx.execute(
            "INSERT INTO operations(kind,key,digest,resource_id,phase) VALUES (?1,?2,?3,?4,?5)",
            params![ARCHIVE, key, &digest[..], workspace, agents],
        )?;
        tx.commit()?;
        Ok(candidates)
    }
}

pub(super) fn archive_workspace_agents(
    tx: &Transaction<'_>,
    workspace: &str,
    agents: &[String],
) -> Result<String> {
    let at: String = tx
        .query_row(
            "UPDATE workspaces SET archived=1, archived_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
         metadata=json_set(metadata,'$.mcpArchivedAgentIds',json(?2))
         WHERE id=?1 AND archived=0 RETURNING archived_at",
            params![workspace, json!(agents).to_string()],
            |row| row.get(0),
        )
        .optional()?
        .context("workspace is already archived")?;
    tx.execute(
        "UPDATE agents SET archived=1, archived_at=?2
         WHERE workspace_id=?1 AND archived=0 AND internal=0",
        params![workspace, at],
    )?;
    Ok(at)
}

pub(super) fn archive_candidates(db: &Connection, workspace: &str) -> Result<Vec<String>> {
    ensure!(
        !db.prepare(
            "SELECT 1 FROM agents WHERE workspace_id=?1 AND status IN ('running','initializing')",
        )?
        .exists([workspace])?,
        "workspace has active agents"
    );
    let mut q = db.prepare(
        "SELECT id FROM agents WHERE workspace_id=?1 AND archived=0 AND internal=0 ORDER BY id",
    )?;
    Ok(q.query_map([workspace], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn restore_agents(tx: &Transaction<'_>, workspace: &str) -> Result<()> {
    tx.execute(
        "UPDATE agents SET archived=0,archived_at=NULL WHERE workspace_id=?1 AND archived=1
         AND internal=0 AND id IN (SELECT j.value FROM workspaces w,
           json_each(w.metadata,'$.mcpArchivedAgentIds') j WHERE w.id=?1 AND w.archived=1)",
        [workspace],
    )?;
    tx.execute(
        "UPDATE workspaces SET metadata=json_remove(metadata,'$.mcpArchivedAgentIds')
         WHERE id=?1 AND archived=1 AND json_type(metadata,'$.mcpArchivedAgentIds')='array'",
        [workspace],
    )?;
    Ok(())
}
