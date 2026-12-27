use super::*;
use crate::{Agent, LaunchSettings, PromptParts, Workspace};
use std::collections::BTreeMap;

fn fixture() -> Result<(tempfile::TempDir, Store, Workspace)> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(&dir.path().join("host.db"))?;
    let cwd = dir.path().to_str().unwrap().to_owned();
    let project = db.register(&cwd, "Fixture", false)?;
    let workspace = db.create_workspace(
        "fixture-workspace",
        Workspace {
            id: String::new(),
            project_id: project.id,
            name: "Fixture".into(),
            cwd,
            kind: "directory".into(),
            archived: false,
            background: false,
        },
    )?;
    Ok((dir, db, workspace))
}

fn insert(db: &Store, id: &str, workspace: &str, internal: bool) -> Result<()> {
    db.0.execute(
        "INSERT INTO agents(id,workspace_id,provider,title,status,background,internal)
         VALUES (?1,?2,'codex','Repeated title','idle',0,?3)",
        params![id, workspace, internal],
    )?;
    Ok(())
}

#[test]
fn deletion_removes_only_target_data_and_keeps_all_receipts_across_restart() -> Result<()> {
    let (dir, mut db, workspace) = fixture()?;
    let file = dir.path().join("untouched-project-file");
    std::fs::write(&file, "project file")?;
    insert(&db, "unrelated", &workspace.id, false)?;
    let mut candidate: Agent = db.agent("unrelated")?;
    candidate.id.clear();
    let env = BTreeMap::from([("FIXTURE_SETTING".into(), "fixture-value".into())]);
    let launch = || LaunchSettings {
        tool_policy: None,
        instructions: Some("fixture instructions"),
        mcp_servers: None,
        environment: Some(&env),
        delegated_source_workspace: None,
    };
    let args = json!({"newWorkspace":{"path":workspace.cwd}});
    let (_, reserved) = db.reserve_run_workspace("create", &args)?;
    assert!(reserved.is_none());
    let (agent, fresh) = db.create_agent_with_launch(
        "create",
        candidate.clone(),
        None,
        None,
        &PromptParts::default(),
        launch(),
    )?;
    assert!(fresh);
    db.record(
        &agent.id,
        "session_started",
        json!({"session_id":"provider-fixture"}),
    )?;
    let (message, _) = db.enqueue(&agent.id, "send", "fixture text")?;
    db.claim(&agent.id)?.context("fixture claim")?;
    db.record(&agent.id, "completed", json!({}))?;
    db.record("unrelated", "user_message", json!({"text":"unrelated"}))?;
    db.0.execute_batch(
        "CREATE TABLE paseo_import_queue_metadata(recipient_id TEXT PRIMARY KEY, text TEXT NOT NULL);
         CREATE TABLE paseo_import_queue_recipients(recipient_id TEXT PRIMARY KEY);",
    )?;
    for id in [&agent.id, "unrelated"] {
        db.0.execute(
            "INSERT INTO paseo_import_queue_metadata VALUES(?1,'old prompt')",
            [id],
        )?;
        db.0.execute("INSERT INTO paseo_import_queue_recipients VALUES(?1)", [id])?;
    }
    db.0.execute(
        "INSERT INTO rewinds(agent_id,request_key,target,head,original_session,turns_before,turns_removed,status)
         VALUES(?1,'resolved',1,2,'provider-fixture',2,1,'rejected')",
        [&agent.id],
    )?;
    db.archive_agent(&agent.id, true)?;
    db.set_workspace_archived(&workspace.id, true)?;
    let revision = db.archive_head(Some(&workspace.id))?.revision;
    let workspace_revision = db.archive_head(None)?.revision;
    let selector = &agent.id[..agent.id.len() - 1];
    assert_eq!(
        db.resolve_agent_deletion("delete", selector)?,
        (agent.id.clone(), workspace.id.clone(), false)
    );
    assert!(db.delete_idle_agent("delete", selector, &agent.id, &workspace.id)?);
    assert!(db.agent(&agent.id).is_err());
    assert!(db.legacy_timeline(&agent.id, 0, 100)?.is_empty());
    assert_eq!(db.send_outcome(&agent.id, &message)?, None);
    assert!(db.agent_instructions(&agent.id, "codex")?.is_none());
    assert!(db.agent_environment(&agent.id, "codex")?.is_empty());
    assert_eq!(db.archive_head(Some(&workspace.id))?.revision, revision + 1);
    assert_eq!(db.archive_head(None)?.revision, workspace_revision + 1);
    for query in [
        "SELECT recipient_id FROM paseo_import_queue_metadata",
        "SELECT recipient_id FROM paseo_import_queue_recipients",
    ] {
        let mut statement = db.0.prepare(query)?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(rows, ["unrelated"]);
    }
    assert_eq!(db.legacy_timeline("unrelated", 0, 100)?.len(), 1);
    assert_eq!(db.workspace(&workspace.id)?.cwd, workspace.cwd);
    assert_eq!(std::fs::read_to_string(file)?, "project file");
    assert!(!db.0.prepare("PRAGMA foreign_key_check")?.exists([])?);

    drop(db);
    let mut db = Store::open(&dir.path().join("host.db"))?;
    let replacement = format!("{selector}-new");
    insert(&db, &replacement, &workspace.id, false)?;
    assert_eq!(
        db.resolve_agent_deletion("delete", selector)?,
        (agent.id.clone(), workspace.id.clone(), true)
    );
    assert!(!db.delete_idle_agent("delete", selector, &agent.id, &workspace.id)?);
    assert!(db.resolve_agent_deletion("delete", &agent.id).is_err());
    assert!(
        db.delete_idle_agent("delete", selector, &replacement, &workspace.id)
            .is_err()
    );
    assert!(
        db.delete_idle_agent("delete", selector, &agent.id, "wrong-workspace")
            .is_err()
    );
    assert!(db.agent(&replacement).is_ok());
    assert!(db.has_agent_receipt("create")?);
    assert!(db.has_message_receipt("send")?);
    assert!(db.reserve_run_workspace("create", &args).is_err());
    assert!(
        db.create_agent_with_launch(
            "create",
            candidate,
            None,
            None,
            &PromptParts::default(),
            launch()
        )
        .is_err()
    );
    assert_eq!(db.agents(false)?.len(), 2);
    Ok(())
}

#[test]
fn target_is_resolved_again_at_write_and_a_failure_rolls_back_history_and_receipt() -> Result<()> {
    let (_dir, mut db, workspace) = fixture()?;
    insert(&db, "Agent%first", &workspace.id, false)?;
    insert(&db, "agent-other", &workspace.id, false)?;
    insert(&db, "hidden", &workspace.id, true)?;
    for selector in [
        "Repeated title",
        "agent%",
        "hidden",
        "",
        "Agent\n",
        " Agent",
    ] {
        assert!(
            db.resolve_agent_deletion("delete", selector).is_err(),
            "{selector:?}"
        );
    }
    assert_eq!(
        db.resolve_agent_deletion("delete", "Agent%")?,
        ("Agent%first".into(), workspace.id.clone(), false)
    );
    insert(&db, "Agent%second", &workspace.id, false)?;
    assert!(
        db.delete_idle_agent("delete", "Agent%", "Agent%first", &workspace.id)
            .is_err()
    );
    insert(&db, "Agent%", &workspace.id, false)?;
    assert_eq!(db.resolve_agent_deletion("delete", "Agent%")?.0, "Agent%");
    assert!(
        db.delete_idle_agent("delete", "Agent%", "Agent%first", &workspace.id)
            .is_err()
    );

    db.record("Agent%", "text_delta", json!({"text":"keep on failure"}))?;
    db.0.execute_batch(
        "CREATE TRIGGER reject_receipt BEFORE INSERT ON operations WHEN NEW.kind='agent_delete'
         BEGIN SELECT RAISE(ABORT, 'fixture aborts the final write'); END;",
    )?;
    assert!(
        db.delete_idle_agent("delete", "Agent%", "Agent%", &workspace.id)
            .is_err()
    );
    assert_eq!(db.legacy_timeline("Agent%", 0, 100)?.len(), 1);
    assert!(!db.resolve_agent_deletion("delete", "Agent%")?.2);
    db.0.execute_batch("DROP TRIGGER reject_receipt")?;
    assert!(db.delete_idle_agent("delete", "Agent%", "Agent%", &workspace.id)?);
    assert!(db.agent("Agent%first").is_ok() && db.agent("Agent%second").is_ok());
    assert!(db.resolve_agent_deletion("new-key", "Agent%").is_err());
    Ok(())
}

#[test]
fn active_or_dependent_state_prevents_deletion_without_reserving_the_key() -> Result<()> {
    let (_dir, mut db, workspace) = fixture()?;
    insert(&db, "target", &workspace.id, false)?;
    let source = db.create_workspace(
        "schedule-source",
        Workspace {
            id: String::new(),
            name: "Source".into(),
            ..workspace.clone()
        },
    )?;
    let attempt = |db: &mut Store, message| -> Result<()> {
        let error = db
            .delete_idle_agent("delete", "target", "target", &workspace.id)
            .unwrap_err();
        assert_eq!(error.to_string(), message);
        assert!(!db.resolve_agent_deletion("delete", "target")?.2);
        Ok(())
    };
    for status in ["running", "initializing", "waiting"] {
        db.0.execute("UPDATE agents SET status=?1 WHERE id='target'", [status])?;
        attempt(&mut db, "agent is active")?;
    }
    db.0.execute("UPDATE agents SET status='closed' WHERE id='target'", [])?;
    for dispatch in ["pending", "started", "steering", "imported"] {
        db.0.execute(
            "INSERT INTO queue(id,agent_id,prompt,held,dispatch) VALUES('queued','target','fixture',1,?1)",
            [dispatch],
        )?;
        attempt(&mut db, "agent has queued work")?;
        db.0.execute("DELETE FROM queue WHERE id='queued'", [])?;
    }
    insert(&db, "child", &workspace.id, true)?;
    db.0.execute(
        "UPDATE agents SET parent_id='target',archived=1 WHERE id='child'",
        [],
    )?;
    attempt(&mut db, "agent has child agents")?;
    db.0.execute("UPDATE agents SET parent_id=NULL WHERE id='child'", [])?;
    for state in ["pending", "unknown"] {
        db.0.execute(
            "INSERT INTO rewinds(agent_id,request_key,target,head,original_session,turns_before,turns_removed,status)
             VALUES('target','unsettled',1,2,'native-fixture',2,1,?1)",
            [state],
        )?;
        attempt(&mut db, "agent has an unresolved rewind")?;
        db.0.execute("DELETE FROM rewinds WHERE agent_id='target'", [])?;
    }
    db.0.execute(
        "INSERT INTO scheduled_workspaces(workspace_id,source_id,run_key,agent_id,message_id,archive_on_finish,settled)
         VALUES(?1,?2,'scheduled','target','old-message',0,1)",
        params![workspace.id, source.id],
    )?;
    attempt(&mut db, "agent is retained by a schedule")?;
    db.0.execute(
        "DELETE FROM scheduled_workspaces WHERE run_key='scheduled'",
        [],
    )?;
    db.0.execute(
        "INSERT INTO schedules(id,config) VALUES('imported',?1)",
        [
            json!({"format":"paseo-schedule-v1","target":{"type":"agent","agentId":"target"}})
                .to_string(),
        ],
    )?;
    attempt(&mut db, "agent is retained by a schedule")?;
    db.0.execute("DELETE FROM schedules WHERE id='imported'", [])?;
    db.0.execute(
        "INSERT INTO send_outcomes VALUES('orphan-running','target','running')",
        [],
    )?;
    attempt(&mut db, "agent has work with an uncertain outcome")?;
    db.0.execute("DELETE FROM send_outcomes WHERE agent_id='target'", [])?;
    db.0.execute("INSERT INTO run_output_turn VALUES('target',1,NULL)", [])?;
    attempt(&mut db, "agent has work with an uncertain outcome")?;
    db.0.execute(
        "UPDATE run_output_turn SET end_seq=2 WHERE agent_id='target'",
        [],
    )?;
    db.record("target", "interrupted", json!({}))?;
    attempt(&mut db, "agent has work with an uncertain outcome")?;
    db.record("target", "completed", json!({}))?;
    assert!(db.delete_idle_agent("delete", "target", "target", &workspace.id)?);
    Ok(())
}

#[test]
fn concurrent_retries_have_one_commit_and_one_replay() -> Result<()> {
    let (dir, db, workspace) = fixture()?;
    insert(&db, "agent-race", &workspace.id, false)?;
    let (_, workspace, replay) = db.resolve_agent_deletion("delete", "agent-r")?;
    assert!(!replay);
    let path = dir.path().join("host.db");
    let first = Store::open(&path)?;
    let second = Store::open(&path)?;
    let barrier = std::sync::Barrier::new(2);
    let delete = |mut other: Store| -> Result<bool> {
        barrier.wait();
        other.delete_idle_agent("delete", "agent-r", "agent-race", &workspace)
    };
    let (one, two) = std::thread::scope(|scope| {
        let first = scope.spawn(|| delete(first));
        let second = scope.spawn(|| delete(second));
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_ne!(one?, two?);
    assert_eq!(
        db.resolve_agent_deletion("delete", "agent-r")?,
        ("agent-race".into(), workspace, true)
    );
    Ok(())
}
