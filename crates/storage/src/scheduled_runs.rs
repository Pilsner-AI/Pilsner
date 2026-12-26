//! Durable workspaces owned by individual scheduled agent runs.
use super::{worktree, *};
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
            // Preserve the v17 receipt digest for shared checkouts.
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
                INSERT_WORKSPACE,
                params![
                    run,
                    source.project_id,
                    name,
                    source.cwd,
                    kind,
                    true,
                    json!({"parentWorkspaceId":source.id,"title":name}).to_string()
                ],
            )?;
            bind_run(&tx, &run, &source.id, key, archive_on_finish)?;
            tx.execute(
                "UPDATE operations SET phase='created' WHERE kind=?1 AND key=?2",
                params![CREATE, key],
            )?;
        }
        let workspace = owned_workspace(&tx, &run, source, key, archive_on_finish)?;
        tx.commit()?;
        Ok((workspace, new))
    }

    /// Reserve the workspace ID before preparing the Git checkout. A local
    /// run with the same key must conflict, even before the Git run is published.
    pub fn reserve_scheduled_worktree(
        &mut self,
        run_key: &str,
        source_id: &str,
        name: &str,
        archive_on_finish: bool,
    ) -> Result<String> {
        ensure!(!name.trim().is_empty(), "invalid workspace name");
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let body = worktree_receipt(source_id, name, archive_on_finish);
        let id = worktree::reserve_worktree(&tx, CREATE, run_key, &body, None)?;
        match worktree::worktree_phase(&tx, CREATE, run_key, &id)?.as_str() {
            "reserved" => {
                active_git_source(&tx, source_id)?;
            }
            "created" => {
                owned_workspace(&tx, &id, source_id, run_key, archive_on_finish)?;
            }
            _ => anyhow::bail!("invalid scheduled worktree receipt"),
        }
        tx.commit()?;
        Ok(id)
    }

    /// Publish a prepared checkout and its run ownership in one transaction.
    /// Replay checks the original receipt and returns the saved descriptor as-is.
    pub fn publish_scheduled_worktree(
        &mut self,
        run_key: &str,
        source_id: &str,
        ws: Workspace,
        metadata: &Value,
        archive_on_finish: bool,
    ) -> Result<(Workspace, bool)> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let phase = worktree::worktree_phase(&tx, CREATE, run_key, &ws.id)?;
        receipt(
            &tx,
            CREATE,
            run_key,
            &worktree_receipt(source_id, &ws.name, archive_on_finish),
            "wks",
        )?;
        let new = match phase.as_str() {
            "reserved" => {
                let source = active_git_source(&tx, source_id)?;
                ensure!(
                    ws.project_id == source.project_id
                        && Path::new(&ws.cwd) != Path::new(&source.cwd),
                    "scheduled worktree must be a separate checkout of the source project"
                );
                ensure!(ws.background && !ws.archived, "invalid scheduled worktree");
                let mut fields = metadata
                    .as_object()
                    .context("invalid scheduled worktree metadata")?
                    .clone();
                fields.insert("parentWorkspaceId".into(), json!(source_id));
                fields.insert("title".into(), json!(ws.name));
                worktree::insert_worktree(&tx, CREATE, run_key, &ws, &Value::Object(fields))?;
                bind_run(&tx, &ws.id, source_id, run_key, archive_on_finish)?;
                true
            }
            "created" => false,
            _ => anyhow::bail!("invalid scheduled worktree receipt"),
        };
        worktree::published_worktree(&tx, &ws)?;
        let workspace = owned_workspace(&tx, &ws.id, source_id, run_key, archive_on_finish)?;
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

fn worktree_receipt(source_id: &str, name: &str, archive_on_finish: bool) -> Value {
    json!({"source":source_id,"name":name,"isolation":"worktree","archiveOnFinish":archive_on_finish})
}

fn active_git_source(tx: &Transaction<'_>, id: &str) -> Result<Workspace> {
    let source = tx
        .query_row(
            "SELECT w.* FROM workspaces w JOIN projects p ON p.id=w.project_id
             WHERE w.id=?1 AND w.archived=0 AND p.kind='git'
               AND w.kind IN ('worktree','local_checkout','checkout')",
            [id],
            records::workspace,
        )
        .optional()?
        .context("active Git source workspace not found")?;
    ensure!(
        Path::new(&source.cwd).is_absolute(),
        "invalid source workspace path"
    );
    Ok(source)
}

fn bind_run(
    tx: &Transaction<'_>,
    workspace: &str,
    source: &str,
    key: &str,
    archive_on_finish: bool,
) -> Result<()> {
    tx.execute(
        "INSERT INTO scheduled_workspaces(workspace_id,source_id,run_key,archive_on_finish)
         VALUES (?1,?2,?3,?4)",
        params![workspace, source, key, archive_on_finish],
    )?;
    Ok(())
}

fn owned_workspace(
    tx: &Transaction<'_>,
    workspace: &str,
    source: &str,
    key: &str,
    archive_on_finish: bool,
) -> Result<Workspace> {
    tx.query_row(
        "SELECT w.* FROM workspaces w JOIN scheduled_workspaces s ON s.workspace_id=w.id
         WHERE w.id=?1 AND s.source_id=?2 AND s.run_key=?3 AND s.archive_on_finish=?4",
        params![workspace, source, key, archive_on_finish],
        records::workspace,
    )
    .context("scheduled workspace ownership missing")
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

    fn worktree_candidate(source: &Workspace, id: &str) -> Workspace {
        Workspace {
            id: id.into(),
            project_id: source.project_id.clone(),
            name: "Run".into(),
            cwd: format!("{}/{id}", source.cwd),
            kind: "worktree".into(),
            archived: false,
            background: true,
        }
    }

    #[test]
    fn scheduled_worktree_reservation_survives_restart_and_scopes_operations() -> Result<()> {
        let (temp, mut db, source) = fixture()?;
        let id = db.reserve_scheduled_worktree("run", &source.id, "Run", true)?;
        assert_eq!(id.len(), 20);
        assert!(id.starts_with("wks_"));
        assert!(db.workspace(&id).is_err());
        drop(db);

        let mut db = Store::open(&temp.path().join("host.db"))?;
        assert_eq!(
            db.reserve_scheduled_worktree("run", &source.id, "Run", true)?,
            id
        );
        for (parent, name, archive) in [
            ("another-source", "Run", true),
            (&source.id, "Different", true),
            (&source.id, "Run", false),
        ] {
            assert!(
                db.reserve_scheduled_worktree("run", parent, name, archive)
                    .is_err()
            );
        }
        assert!(
            db.create_scheduled_workspace("run", &source.id, "Run", true)
                .is_err()
        );
        db.create_scheduled_workspace("local-first", &source.id, "Run", true)?;
        assert!(
            db.reserve_scheduled_worktree("local-first", &source.id, "Run", true)
                .is_err()
        );

        let candidate = worktree_candidate(&source, &id);
        let fields = json!({"branch":"scheduled"});
        let body = json!({"ordinary":true});
        assert!(db.reserve_worktree("ordinary", &body, Some(&id)).is_err());
        let ordinary_id = db.reserve_worktree("run", &body, None)?;
        assert_ne!(ordinary_id, id);
        assert!(
            db.publish_worktree("run", candidate.clone(), &fields)
                .is_err()
        );
        let ordinary =
            db.publish_worktree("run", worktree_candidate(&source, &ordinary_id), &fields)?;
        assert!(
            db.publish_scheduled_worktree("run", &source.id, ordinary, &fields, true)
                .is_err()
        );
        assert!(db.workspace(&id).is_err());
        assert!(
            db.publish_scheduled_worktree("run", &source.id, candidate, &fields, true)?
                .1
        );
        Ok(())
    }

    #[test]
    fn scheduled_worktree_validates_source_and_rolls_back_failed_ownership() -> Result<()> {
        let (_temp, mut db, source) = fixture()?;
        let dir = db.register(&format!("{}/dir", source.cwd), "Directory", false)?;
        let mut non_git = source.clone();
        non_git.id.clear();
        non_git.project_id = dir.id;
        non_git.kind = "directory".into();
        let non_git = db.create_workspace("non-git", non_git)?;
        assert!(
            db.reserve_scheduled_worktree("run", &non_git.id, "Run", false)
                .is_err()
        );
        db.set_workspace_archived(&source.id, true)?;
        assert!(
            db.reserve_scheduled_worktree("run", &source.id, "Run", false)
                .is_err()
        );
        db.set_workspace_archived(&source.id, false)?;
        let id = db.reserve_scheduled_worktree("run", &source.id, "Run", false)?;
        let candidate = worktree_candidate(&source, &id);
        let fields = json!({});

        for (parent, changed, archive) in [
            (&non_git.id, candidate.clone(), false),
            (
                &source.id,
                Workspace {
                    project_id: non_git.project_id,
                    ..candidate.clone()
                },
                false,
            ),
            (
                &source.id,
                Workspace {
                    cwd: source.cwd.clone(),
                    ..candidate.clone()
                },
                false,
            ),
            (
                &source.id,
                Workspace {
                    name: "Different".into(),
                    ..candidate.clone()
                },
                false,
            ),
            (&source.id, candidate.clone(), true),
        ] {
            assert!(
                db.publish_scheduled_worktree("run", parent, changed, &fields, archive)
                    .is_err()
            );
        }
        db.set_workspace_archived(&source.id, true)?;
        assert!(
            db.publish_scheduled_worktree("run", &source.id, candidate.clone(), &fields, false)
                .is_err()
        );
        db.set_workspace_archived(&source.id, false)?;

        db.0.execute_batch(
            "CREATE TEMP TRIGGER fail_scheduled_binding BEFORE INSERT ON scheduled_workspaces
             BEGIN SELECT RAISE(ABORT,'registration interrupted'); END;",
        )?;
        let error = db
            .publish_scheduled_worktree("run", &source.id, candidate.clone(), &fields, false)
            .unwrap_err();
        assert!(error.to_string().contains("registration interrupted"));
        assert!(db.workspace(&id).is_err());
        db.0.execute_batch("DROP TRIGGER fail_scheduled_binding")?;
        assert_eq!(
            db.reserve_scheduled_worktree("run", &source.id, "Run", false)?,
            id
        );
        assert_eq!(
            db.publish_scheduled_worktree("run", &source.id, candidate.clone(), &fields, false)?,
            (candidate, true)
        );
        Ok(())
    }

    #[test]
    fn scheduled_worktree_replay_preserves_renaming_archival_and_settlement() -> Result<()> {
        let (_temp, mut db, source) = fixture()?;
        let id = db.reserve_scheduled_worktree("run", &source.id, "Run", true)?;
        let candidate = worktree_candidate(&source, &id);
        let fields = json!({"branch":"scheduled","title":"Other","parentWorkspaceId":"other"});
        let (workspace, new) =
            db.publish_scheduled_worktree("run", &source.id, candidate.clone(), &fields, true)?;
        assert_eq!(workspace, candidate);
        assert!(new);
        let published_fields = db.workspace_fields(&id)?;
        assert_eq!(published_fields["parentWorkspaceId"], source.id);
        assert_eq!(published_fields["title"], "Run");
        assert_eq!(published_fields["branch"], "scheduled");

        db.update_workspace_for_automation(&id, &json!({"title":"User Rename"}))?;
        insert_agent(&db, &candidate, "bound-agent")?;
        db.0.execute(
            "UPDATE scheduled_workspaces SET agent_id='bound-agent', message_id='initial' WHERE run_key='run'",
            [],
        )?;
        assert!(db.finish_scheduled_workspace(&id, "bound-agent")?);
        assert!(!db.workspace(&source.id)?.archived);
        db.set_workspace_archived(&source.id, true)?;
        assert_eq!(
            db.reserve_scheduled_worktree("run", &source.id, "Run", true)?,
            id
        );

        let (saved, new) =
            db.publish_scheduled_worktree("run", &source.id, candidate, &json!({}), true)?;
        assert!(!new);
        assert_eq!(saved.id, id);
        assert_eq!(saved.name, "User Rename");
        assert!(saved.archived && db.agent("bound-agent")?.archived);
        assert!(!db.pending_scheduled_archive(&id)?);
        assert!(!db.finish_scheduled_workspace(&id, "bound-agent")?);
        assert_eq!(db.workspace_fields(&id)?["branch"], "scheduled");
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
