//! The MCP archive receipt and the archived agents share a transaction.
use super::*;
use serde_json::json;

const ARCHIVE: &str = "mcp_workspace_archive";

impl Store {
    pub fn create_mcp_local_workspace(
        &mut self,
        key: &str,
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
        }
        let id = write_workspace(&tx, key, &ws, title, metadata, parent)?;
        tx.commit()?;
        Ok((self.workspace(&id)?, registered))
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
        let agents = json!(candidates).to_string();
        let updated = tx.execute(
            "UPDATE workspaces SET archived=1, archived_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
             metadata=json_set(metadata,'$.mcpArchivedAgentIds',json(?2))
             WHERE id=?1 AND archived=0",
            params![workspace, agents],
        )?;
        ensure!(updated == 1, "workspace is already archived");
        tx.execute(
            "UPDATE agents SET archived=1, archived_at=(SELECT archived_at FROM workspaces WHERE id=?1)
             WHERE workspace_id=?1 AND archived=0 AND internal=0",
            [workspace],
        )?;
        let digest = Sha256::digest(workspace.as_bytes());
        tx.execute(
            "INSERT INTO operations(kind,key,digest,resource_id,phase) VALUES (?1,?2,?3,?4,?5)",
            params![ARCHIVE, key, &digest[..], workspace, agents],
        )?;
        tx.commit()?;
        Ok(candidates)
    }
}

fn archive_candidates(db: &Connection, workspace: &str) -> Result<Vec<String>> {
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
