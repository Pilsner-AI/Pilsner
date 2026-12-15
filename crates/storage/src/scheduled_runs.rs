//! Durable workspaces owned by individual scheduled agent runs.
use super::*;
use serde_json::json;

const CREATE: &str = "scheduled_workspace";

impl Store {
    /// The returned flag is true only when this request created the workspace.
    pub fn create_scheduled_workspace(
        &mut self,
        key: &str,
        source: &str,
        name: &str,
        archive_on_finish: bool,
    ) -> Result<(Workspace, bool)> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (run, new) = receipt(
            &tx,
            CREATE,
            key,
            &json!({"source":source,"name":name,"archiveOnFinish":archive_on_finish}),
            "ws",
        )?;
        if new {
            ensure!(!name.trim().is_empty(), "invalid workspace name");
            let source = tx
                .query_row(
                    "SELECT * FROM workspaces WHERE id=?1 AND archived=0",
                    [source],
                    records::workspace,
                )
                .optional()?
                .context("active source workspace not found")?;
            ensure!(
                Path::new(&source.cwd).is_absolute(),
                "invalid workspace path"
            );
            let kind = if source.kind == "directory" {
                "directory"
            } else {
                "local_checkout"
            };
            tx.execute(
                "INSERT INTO workspaces(id,project_id,name,cwd,kind,background,metadata)
                 VALUES(?1,?2,?3,?4,?5,1,json_object('parentWorkspaceId',?6,'title',?3))",
                params![run, source.project_id, name, source.cwd, kind, source.id],
            )?;
            tx.execute(
                "INSERT INTO scheduled_workspaces(workspace_id,source_id,run_key,archive_on_finish)
                 VALUES (?1,?2,?3,?4)",
                params![run, source.id, key, archive_on_finish],
            )?;
            tx.execute(
                "UPDATE operations SET phase='created' WHERE kind=?1 AND key=?2",
                params![CREATE, key],
            )?;
        }
        let workspace = tx.query_row(
            "SELECT w.* FROM workspaces w JOIN scheduled_workspaces s ON s.workspace_id=w.id
             WHERE w.id=?1 AND s.run_key=?2",
            params![run, key],
            records::workspace,
        )?;
        tx.commit()?;
        Ok((workspace, new))
    }

    pub fn schedule_source(&self, cwd: &str) -> Result<Workspace> {
        let mut query = self.0.prepare_cached(
            "SELECT w.* FROM workspaces w
             WHERE w.cwd=?1 AND w.archived=0 AND NOT EXISTS (
                SELECT 1 FROM scheduled_workspaces r WHERE r.workspace_id=w.id
             ) LIMIT 2",
        )?;
        let mut rows = query.query([cwd])?;
        let source =
            records::workspace(rows.next()?.context("target workspace is not registered")?)?;
        ensure!(
            rows.next()?.is_none(),
            "multiple workspaces share this directory"
        );
        Ok(source)
    }

    pub fn pending_scheduled_archive(&self, workspace: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT 1 FROM scheduled_workspaces
                 WHERE workspace_id=?1 AND archive_on_finish=1 AND settled=0",
            )?
            .exists([workspace])?)
    }

    /// Consume the archive decision when policy or outside work requires retention.
    pub fn retain_scheduled_workspace(&mut self, workspace: &str, agent: &str) -> Result<()> {
        settle(&self.0, workspace, agent)?;
        Ok(())
    }

    /// Settle the first terminal delivery, archiving only an exclusive and idle run workspace.
    pub fn finish_scheduled_workspace(&mut self, workspace: &str, agent: &str) -> Result<bool> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut archived = false;
        if settle(&tx, workspace, agent)? == Some(true) {
            // Use the ordinary workspace restore marker to restore just this agent.
            archived = tx.execute(
                "UPDATE workspaces SET archived=1,archived_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                 metadata=json_set(metadata,'$.mcpArchivedAgentIds',json_array(?2))
                 WHERE id=?1 AND archived=0
                 AND EXISTS(SELECT 1 FROM agents WHERE id=?2 AND workspace_id=?1 AND archived=0
                            AND internal=0 AND status IN ('idle','error','closed'))
                 AND NOT EXISTS(SELECT 1 FROM agents WHERE workspace_id=?1 AND
                                ((internal=0 AND id<>?2) OR status IN ('initializing','running')))
                 AND NOT EXISTS(SELECT 1 FROM queue q JOIN agents a ON a.id=q.agent_id
                                WHERE a.workspace_id=?1 AND q.dispatch<>'imported')
                 AND NOT EXISTS(SELECT 1 FROM rewinds r JOIN agents a ON a.id=r.agent_id
                                WHERE a.workspace_id=?1 AND r.status IN ('pending','unknown'))",
                params![workspace, agent],
            )? == 1;
            if archived {
                tx.execute(
                    "UPDATE agents SET archived=1,
                        archived_at=(SELECT archived_at FROM workspaces WHERE id=?1)
                     WHERE workspace_id=?1 AND id=?2",
                    params![workspace, agent],
                )?;
            }
        }
        tx.commit()?;
        Ok(archived)
    }
}

fn settle(db: &Connection, workspace: &str, agent: &str) -> Result<Option<bool>> {
    Ok(db
        .query_row(
            "UPDATE scheduled_workspaces SET settled=1
             WHERE workspace_id=?1 AND agent_id=?2 AND settled=0
             AND EXISTS(SELECT 1 FROM agents WHERE id=?2 AND workspace_id=?1 AND internal=0)
             RETURNING archive_on_finish",
            params![workspace, agent],
            |row| row.get(0),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<(tempfile::TempDir, Store, Workspace)> {
        let temp = tempfile::tempdir()?;
        let mut db = Store::open(&temp.path().join("host.db"))?;
        let root = temp.path().to_str().context("fixture path is not UTF-8")?;
        let project = db.register(root, "Synthetic", true)?;
        let source = db.create_workspace(
            "source",
            Workspace {
                id: String::new(),
                project_id: project.id,
                name: "Source".into(),
                cwd: format!("{root}/./source"),
                kind: "worktree".into(),
                archived: false,
                background: false,
            },
        )?;
        Ok((temp, db, source))
    }

    fn insert_agent(db: &Store, workspace: &Workspace, id: &str) -> Result<()> {
        db.0.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,background)
             VALUES (?1,?2,'codex','Fixture','idle',1)",
            params![id, workspace.id],
        )?;
        Ok(())
    }

    fn bound_run(db: &mut Store, source: &Workspace, archive: bool) -> Result<Workspace> {
        let run = db
            .create_scheduled_workspace("run", &source.id, "Run", archive)?
            .0;
        insert_agent(db, &run, "bound-agent")?;
        db.0.execute(
            "UPDATE scheduled_workspaces SET agent_id='bound-agent', message_id='scheduled-initial-message' WHERE run_key='run'",
            [],
        )?;
        Ok(run)
    }

    #[test]
    fn scheduled_workspace_replays_its_own_id_and_preserves_lexical_source() -> Result<()> {
        let (_temp, mut db, source) = fixture()?;
        let (run, new) = db.create_scheduled_workspace("run", &source.id, "Run", true)?;
        assert!(new && run.background && !run.archived);
        assert_ne!(run.id, source.id);
        assert_eq!(run.cwd, source.cwd);
        assert_eq!(run.project_id, source.project_id);
        assert_eq!(run.kind, "local_checkout");
        let parent: String = db.0.query_row(
            "SELECT json_extract(metadata,'$.parentWorkspaceId') FROM workspaces WHERE id=?1",
            [&run.id],
            |row| row.get(0),
        )?;
        assert_eq!(parent, source.id);
        assert_eq!(db.schedule_source(&source.cwd)?, source);
        let mut duplicate = source.clone();
        duplicate.id.clear();
        let second = db.create_workspace("duplicate", duplicate)?;
        assert!(db.schedule_source(&source.cwd).is_err());
        db.set_workspace_archived(&second.id, true)?;
        assert_eq!(db.schedule_source(&source.cwd)?, source);
        db.set_workspace_archived(&source.id, true)?;
        assert!(db.schedule_source(&source.cwd).is_err());
        assert_eq!(
            db.create_scheduled_workspace("run", &source.id, "Run", true)?,
            (run, false)
        );
        assert!(
            db.create_scheduled_workspace("run", &source.id, "Run", false)
                .is_err()
        );
        assert!(
            db.create_scheduled_workspace("run", &source.id, "Changed", true)
                .is_err()
        );
        assert!(
            db.create_scheduled_workspace("another", &source.id, "Run", true)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn scheduled_archive_is_bound_to_the_agent_and_restore_does_not_rearm_it() -> Result<()> {
        let (_temp, mut db, source) = fixture()?;
        insert_agent(&db, &source, "unrelated")?;
        let run = bound_run(&mut db, &source, true)?;
        assert!(db.pending_scheduled_archive(&run.id)?);
        assert!(!db.finish_scheduled_workspace(&source.id, "unrelated")?);
        assert!(!db.finish_scheduled_workspace(&run.id, "unrelated")?);
        db.retain_scheduled_workspace(&run.id, "unrelated")?;
        assert!(db.pending_scheduled_archive(&run.id)?);
        assert!(db.finish_scheduled_workspace(&run.id, "bound-agent")?);
        assert!(db.workspace(&run.id)?.archived);
        assert!(db.agent("bound-agent")?.archived);
        assert!(!db.workspace(&source.id)?.archived);
        assert!(!db.agent("unrelated")?.archived);
        db.set_workspace_archived(&run.id, false)?;
        assert!(!db.agent("bound-agent")?.archived);
        assert!(!db.pending_scheduled_archive(&run.id)?);
        assert!(!db.finish_scheduled_workspace(&run.id, "bound-agent")?);
        assert!(!db.workspace(&run.id)?.archived);
        Ok(())
    }

    #[test]
    fn scheduled_archive_declines_shared_busy_queued_or_explicitly_retained_runs() -> Result<()> {
        for case in ["shared", "busy", "queued", "retained", "no archive"] {
            let (_temp, mut db, source) = fixture()?;
            let run = bound_run(&mut db, &source, case != "no archive")?;
            match case {
                "shared" => {
                    insert_agent(&db, &run, "another-user")?;
                    db.0.execute("UPDATE agents SET archived=1 WHERE id='another-user'", [])?;
                }
                "busy" => {
                    db.0.execute(
                        "UPDATE agents SET status='running' WHERE id='bound-agent'",
                        [],
                    )?;
                }
                "queued" => {
                    db.0.execute(
                        "INSERT INTO queue(id,agent_id,prompt,held)
                         VALUES ('queued','bound-agent','Retain held work',1)",
                        [],
                    )?;
                }
                "retained" => db.retain_scheduled_workspace(&run.id, "bound-agent")?,
                _ => {}
            }
            assert!(
                !db.finish_scheduled_workspace(&run.id, "bound-agent")?,
                "{case}"
            );
            assert!(!db.workspace(&run.id)?.archived, "{case}");
            assert!(!db.agent("bound-agent")?.archived, "{case}");
            let settled: bool = db.0.query_row(
                "SELECT settled FROM scheduled_workspaces WHERE workspace_id=?1",
                [&run.id],
                |row| row.get(0),
            )?;
            assert!(settled, "{case}");
            db.0.execute_batch(
                "DELETE FROM queue; DELETE FROM agents WHERE id='another-user';
                 UPDATE agents SET status='idle' WHERE id='bound-agent';",
            )?;
            assert!(
                !db.finish_scheduled_workspace(&run.id, "bound-agent")?,
                "{case}"
            );
        }
        Ok(())
    }
}
