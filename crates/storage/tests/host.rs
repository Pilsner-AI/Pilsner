use pilsner_storage::*;
use serde_json::json;
fn prepare(db: &mut Store) -> anyhow::Result<Agent> {
    let root = std::env::current_dir()?.display().to_string();
    let p = db.register(&root, "orchard", false)?;
    let ws = Workspace {
        id: String::new(),
        project_id: p.id,
        name: "project".into(),
        cwd: root,
        kind: "directory".into(),
        archived: false,
        background: false,
    };
    let w = db.create_workspace("ws-create", ws.clone())?;
    assert_eq!(w, db.create_workspace("ws-create", ws)?);
    let a = Agent {
        id: String::new(),
        workspace_id: w.id,
        title: "Review".into(),
        status: "idle".into(),
        provider: "codex".into(),
        model: None,
        session_id: None,
        parent_id: None,
        background: false,
        archived: false,
        created: String::new(),
        updated: String::new(),
    };
    let (record, new) = db.create_agent("a-create", a.clone(), Some("review"))?;
    assert!(new);
    assert!(!db.create_agent("a-create", a.clone(), Some("review"))?.1);
    assert!(db.create_agent("a-create", a, Some("other")).is_err());
    Ok(record)
}

#[test]
fn accepted_work_is_never_automatically_resent_after_crash() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let dbfile = dir.path().join("host.db");
    let mut db = Store::open(&dbfile)?;
    let host = db.server_id()?;
    let agent = prepare(&mut db)?.id;
    assert_eq!(db.claim(&agent)?.unwrap().0, "review");
    assert!(db.claim(&agent)?.is_none());
    db.record(&agent, "session_started", json!({"session_id":"native-01"}))?;
    let (pending, _) = db.enqueue(&agent, "follow-up", "publish")?;
    drop(db);
    let mut db = Store::open(&dbfile)?;
    assert_eq!(db.server_id()?, host);
    assert_eq!(db.recover()?, 1);
    assert_eq!(db.recover()?, 0);
    assert_eq!(db.agent(&agent)?.session_id.as_deref(), Some("native-01"));
    assert!(db.claim(&agent)?.is_none());
    assert_eq!(db.pending(&agent)?[0].id, pending);
    assert!(db.pending(&agent)?[0].held);
    assert!(!db.enqueue(&agent, "follow-up", "publish")?.1);
    assert!(db.enqueue(&agent, "follow-up", "other").is_err());
    assert_eq!(db.timeline(&agent, 2, 10)?[0].kind, "interrupted");
    db.update_pending(&agent, &pending, "edit", Some("review more"))?;
    db.update_pending(&agent, &pending, "promote", None)?;
    assert_eq!(db.claim(&agent)?.unwrap().0, "review more");
    db.record(&agent, "completed", json!({}))?;
    let dest = dir.path().join("backup.db");
    db.backup(&dest)?;
    let copy = Store::open(&dest)?;
    assert_eq!(copy.timeline(&agent, 0, 100)?, db.timeline(&agent, 0, 100)?);
    Ok(())
}

#[test]
fn newer_database_is_not_replaced() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(
        "PRAGMA user_version=99; CREATE TABLE future(t); INSERT INTO future VALUES ('keep');",
    )?;
    assert!(Store::open(&path).is_err());
    assert_eq!(
        db.query_row("SELECT t FROM future", [], |r| r.get::<_, String>(0))?,
        "keep"
    );
    Ok(())
}
