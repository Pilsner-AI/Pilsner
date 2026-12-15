//! Reserve the client-visible identity before the first Git side effect.
use super::*;

impl Store {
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
        let (mut resource, new) = receipt(&tx, "workspace", key, body, "wks")?;
        if new {
            resource.truncate(20);
            if let Some(id) = requested {
                ensure!(
                    id.strip_prefix("wks_").is_some_and(|s| s.len() == 16
                        && s.bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
                    "invalid worktree workspace identity"
                );
                resource = id.to_owned();
            }
            ensure!(!tx.prepare("SELECT 1 FROM workspaces WHERE id=?1 UNION ALL SELECT 1 FROM operations WHERE resource_id=?1")?.exists([&resource])?,"workspace identity already reserved");
            tx.execute("UPDATE operations SET resource_id=?1, phase='reserved' WHERE kind='workspace' AND key=?2",params![resource,key])?;
        }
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
        ensure!(
            ws.kind == "worktree" && Path::new(&ws.cwd).is_absolute() && !ws.name.trim().is_empty(),
            "invalid managed workspace"
        );
        let tx = self.0.transaction()?;
        let phase: String = tx
            .query_row(
                "SELECT phase FROM operations WHERE kind='workspace' AND key=?1 AND resource_id=?2",
                params![key, ws.id],
                |row| row.get(0),
            )
            .context("worktree reservation missing")?;
        if phase == "reserved" {
            tx.execute("INSERT INTO workspaces(id,project_id,name,cwd,kind,background,metadata) VALUES(?1,?2,?3,?4,'worktree',?5,?6)",
               params![ws.id,ws.project_id,ws.name,ws.cwd,ws.background,metadata.to_string()])?;
            tx.execute(
                "UPDATE operations SET phase='created' WHERE kind='workspace' AND key=?1",
                [key],
            )?;
        } else {
            ensure!(phase == "created", "invalid worktree receipt");
            let bound:bool=tx.prepare("SELECT 1 FROM workspaces WHERE id=?1 AND project_id=?2 AND cwd=?3 AND kind='worktree'")?.exists(params![ws.id,ws.project_id,ws.cwd])?;
            ensure!(bound, "worktree identity no longer matches this checkout");
        }
        tx.commit()?;
        self.workspace(&ws.id)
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
