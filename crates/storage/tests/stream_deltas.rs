use anyhow::Result;
use pilsner_storage::{Agent, Store, Workspace};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::Path;

fn fixture(path: &Path) -> Result<(Store, String)> {
    let mut db = Store::open(path)?;
    let project = db.register("/synthetic/checkout", "Fixture", false)?;
    let workspace = db.create_workspace(
        "workspace",
        Workspace {
            id: String::new(),
            project_id: project.id,
            name: "Fixture".into(),
            cwd: "/synthetic/checkout".into(),
            kind: "directory".into(),
            archived: false,
            background: false,
        },
    )?;
    let draft: Agent = serde_json::from_value(json!({
        "id":"","workspaceId":workspace.id,"provider":"codex","title":"Fixture",
        "status":"idle","background":false,"archived":false,"created":"","updated":"",
    }))?;
    let (agent, _) = db.create_agent("agent", draft, Some("Synthetic turn"))?;
    assert!(db.claim(&agent.id)?.is_some());
    Ok((db, agent.id))
}

fn delta(kind: &'static str, text: &str) -> (&'static str, Value) {
    (kind, json!({"type":kind,"text":text}))
}

#[test]
fn streamed_rows_interleave_with_single_events_and_survive_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let (mut db, agent) = fixture(&path)?;
    let initial = db.record_turn(&agent, "text_delta", delta("text_delta", "a").1, false)?;
    let before = db.agent(&agent)?;
    let items = vec![
        delta("reasoning_delta", "thinking"),
        delta("text_delta", "b"),
        delta("text_delta", "c"),
    ];
    let rows = db.record_deltas(&agent, items.clone())?;
    assert_eq!(rows.len(), items.len());
    for (index, (row, (kind, data))) in rows.iter().zip(items).enumerate() {
        assert_eq!(row.seq, initial.seq + 1 + index as i64);
        assert_eq!(row.kind, kind);
        assert_eq!(row.data, data);
    }
    for (a, b) in std::iter::once(&initial).chain(rows.iter()).zip(&rows) {
        assert!(a.at <= b.at);
    }
    let saved = db.agent(&agent)?;
    assert_eq!(saved.updated, rows.last().unwrap().at);
    assert_eq!(saved.status, before.status);
    assert_eq!(saved.last_usage, before.last_usage);
    assert_eq!(saved.attention_reason, before.attention_reason);
    drop(db);

    let mut db = Store::open(&path)?;
    let done = db.record_turn(&agent, "completed", json!({"type":"completed"}), false)?;
    assert_eq!(done.seq, rows.last().unwrap().seq + 1);
    let stored = db.timeline(&agent, initial.seq, 20)?;
    for (saved, expected) in stored.iter().zip(rows.iter().chain(std::iter::once(&done))) {
        assert_eq!(saved.seq, expected.seq);
        assert_eq!(saved.kind, expected.kind);
        assert_eq!(saved.data, expected.data);
        assert_eq!(saved.at, expected.at);
    }
    assert_eq!(stored.len(), rows.len() + 1);
    Ok(())
}

#[test]
fn malformed_and_failed_batches_publish_no_partial_rows() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let (mut db, agent) = fixture(&path)?;
    let initial = db.record_turn(&agent, "text_delta", delta("text_delta", "first").1, false)?;
    let updated = db.agent(&agent)?.updated;
    for invalid in [
        vec![],
        vec![delta("text_delta", "x"); 17],
        vec![delta("text_delta", "valid"), delta("completed", "invalid")],
        vec![("text_delta", delta("reasoning_delta", "mismatch").1)],
        vec![("text_delta", json!({"type":"text_delta","text":42}))],
        vec![
            delta("text_delta", &"\u{00e9}".repeat(32_768)),
            delta("text_delta", "x"),
        ],
    ] {
        assert!(db.record_deltas(&agent, invalid).is_err());
    }
    let raw = Connection::open(&path)?;
    raw.execute_batch(
        "CREATE TRIGGER reject_fixture_delta BEFORE INSERT ON timeline
         WHEN NEW.kind='reasoning_delta'
         BEGIN SELECT RAISE(ABORT, 'fixture write failure'); END;",
    )?;
    let failed = db.record_deltas(
        &agent,
        vec![
            delta("text_delta", "valid first row"),
            delta("reasoning_delta", "fail"),
        ],
    );
    assert!(
        failed
            .unwrap_err()
            .to_string()
            .contains("fixture write failure")
    );
    assert!(db.timeline(&agent, initial.seq, 20)?.is_empty());
    assert_eq!(db.agent(&agent)?.updated, updated);
    raw.execute_batch("DROP TRIGGER reject_fixture_delta")?;

    let valid = vec![delta("text_delta", &"\u{00e9}".repeat(2048)); 16];
    let rows = db.record_deltas(&agent, valid)?;
    assert_eq!(rows.len(), 16);
    assert_eq!(rows[0].seq, initial.seq + 1);
    assert_eq!(rows[15].seq, initial.seq + 16);
    Ok(())
}
