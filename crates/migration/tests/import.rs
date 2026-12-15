use pilsner_migration::{MigrationOptions, migrate, rollback};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::TempDir;

// Relevant columns of the identical schema revisions in the two pinned
// upstream releases. Populate exclusively with synthetic records.
const SOURCE_SQL: &str = "
CREATE TABLE schema_versions(module TEXT PRIMARY KEY, version INTEGER NOT NULL, min_reader_version INTEGER NOT NULL);
INSERT INTO schema_versions VALUES ('timeline',2,2),('agent_message_queues',1,1);
CREATE TABLE timeline_scopes(
    id INTEGER PRIMARY KEY, agent_id TEXT NOT NULL, subagent_id TEXT, epoch TEXT NOT NULL,
    next_seq INTEGER NOT NULL, min_seq INTEGER NOT NULL, active_count INTEGER NOT NULL,
    active_max_seq_end INTEGER NOT NULL, retirement_count INTEGER NOT NULL, rewind TEXT, descriptor TEXT,
    child_retired INTEGER NOT NULL DEFAULT 0, provider_switch TEXT, active_segment_start_seq INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE timeline_rows(
    scope_id INTEGER NOT NULL, seq_start INTEGER NOT NULL, seq_end INTEGER NOT NULL, retired_by INTEGER,
    span_start INTEGER NOT NULL, identity TEXT, identity_live INTEGER NOT NULL, turn_id TEXT, turn_trigger INTEGER NOT NULL,
    item_type TEXT NOT NULL, client_message_id TEXT, row TEXT NOT NULL, PRIMARY KEY(scope_id, seq_start)
);
CREATE TABLE timeline_text(scope_id INTEGER NOT NULL, seq_start INTEGER NOT NULL, seq INTEGER NOT NULL,
    text_json TEXT NOT NULL, PRIMARY KEY(scope_id,seq_start,seq));
CREATE TABLE agent_message_queue_recipients(recipient_id TEXT PRIMARY KEY,next_seq INTEGER NOT NULL);
CREATE TABLE agent_message_queue_items(
    recipient_id TEXT NOT NULL REFERENCES agent_message_queue_recipients(recipient_id) ON DELETE CASCADE,
    id_json TEXT NOT NULL, seq INTEGER NOT NULL, enqueued_at TEXT NOT NULL,
    text_json TEXT NOT NULL, attachments_json TEXT NOT NULL, source_json TEXT, session_mode_json TEXT,
    provider_switch_json TEXT, unarchive INTEGER NOT NULL, clear_pending_permissions INTEGER NOT NULL,
    urgency TEXT, held INTEGER NOT NULL, state TEXT NOT NULL, dispatch_attempted_at TEXT, fingerprint_json TEXT,
    PRIMARY KEY(recipient_id,id_json), UNIQUE(recipient_id,seq)
);
";

fn write(root: &Path, path: &str, value: Value) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, value.to_string()).unwrap();
}

const NOW: &str = "2026-01-01T00:00:00.000Z";

fn fixture(root: &Path) -> MigrationOptions {
    let source = root.join("paseo");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("server-id"), "srv_upstream\n").unwrap();
    write(
        &source,
        "projects/projects.json",
        json!([{
            "projectId": "prj_source", "rootPath": "/some/repo", "kind": "git", "displayName": "repo",
            "createdAt": NOW, "updatedAt": NOW, "archivedAt": null
        }]),
    );
    write(
        &source,
        "projects/workspaces.json",
        json!([{
            "workspaceId": "wks_source", "projectId": "prj_source", "cwd": "/some/repo-branch/subdir",
            "kind": "worktree", "displayName": "work", "branch": "topic", "baseBranch": "refs/remotes/upstream/main",
            "worktreeRoot": "/some/repo-branch", "mainRepoRoot": "/some/repo", "isPaseoOwnedWorktree": true,
            "createdAt": NOW, "updatedAt": NOW, "archivedAt": null
        }]),
    );
    for (id, file, ws, parent) in [
        ("agt_a", "agents/agt_a.json", Some("wks_source"), None),
        (
            "agt_b",
            "agents/project-digest/agt_b.json",
            None,
            Some("agt_a"),
        ),
        (
            "agt_c",
            "agents/project-digest/agt_c.json",
            Some("wks_missing"),
            None,
        ),
    ] {
        let mut item = json!({
            "id": id, "cwd": "/some/repo-branch/subdir", "provider": "claude",
            "createdAt": NOW, "updatedAt": NOW, "lastStatus": "running",
            "resumeOnStartup": true, "config": {"model": "fixture"},
            "persistence": {"sessionId": "native", "provider": "claude"},
            "launchEnv": {"SECRET": "never-import"}
        });
        if let Some(ws) = ws {
            item["workspaceId"] = json!(ws);
        }
        if let Some(parent) = parent {
            item["labels"] = json!({"paseo.parent-agent-id":parent});
        }
        write(&source, file, item);
    }
    // Unsupported state must never be parsed or copied.
    fs::create_dir(source.join("schedules")).unwrap();
    fs::write(
        source.join("schedules/fixture.json"),
        "synthetic unsupported state",
    )
    .unwrap();
    MigrationOptions {
        source_home: source,
        destination: root.join("target.db"),
        dry_run: false,
    }
}

fn db_fixture(source: &Path, uncheckpointed: bool) -> Connection {
    let db = Connection::open(source.join("paseo.db")).unwrap();
    if uncheckpointed {
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        db.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    }
    db.execute_batch(SOURCE_SQL).unwrap();
    db.execute_batch(
        "INSERT INTO timeline_scopes(id,agent_id,subagent_id,epoch,next_seq,min_seq,active_count,active_max_seq_end,retirement_count)
            VALUES(1,'agt_a',NULL,'epoch',10,1,1,9,1),(2,'agt_a','child','epoch',10,1,1,9,1);
         INSERT INTO agent_message_queue_recipients VALUES ('agt_a',9),('agt_b',8),('orphan',3);",
    ).unwrap();
    let item = json!({"item":{"type":"assistant_message","text":""},"timestamp":NOW,"seqStart":1,"seqEnd":2});
    db.execute(
        "INSERT INTO timeline_rows VALUES(1,1,2,NULL,1,NULL,1,NULL,0,'assistant_message',NULL,?1),
        (1,3,4,9,1,NULL,0,NULL,0,'assistant_message',NULL,?1),
        (2,1,2,NULL,1,NULL,1,NULL,0,'assistant_message',NULL,?1)",
        [item.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO timeline_text VALUES (1,1,1,?1),(1,1,2,?2)",
        params![r#""before \ud83d""#, r#""\ude80 after""#],
    )
    .unwrap();
    for (agent, id, seq, text, state) in [
        ("agt_a", "msg_shared", 2, "first\0part", "dispatching"),
        ("agt_a", "msg_next", 5, "next", "queued"),
        ("agt_b", "msg_shared", 5, "other agent", "queued"),
        ("orphan", "msg_orphan", 1, "orphan", "queued"),
    ] {
        db.execute(
            "INSERT INTO agent_message_queue_items VALUES
             (?1,?2,?3,?4,?5,'[]',NULL,NULL,NULL,0,1,NULL,0,?6,NULL,NULL)",
            params![
                agent,
                json!(id).to_string(),
                seq,
                NOW,
                json!(text).to_string(),
                state
            ],
        )
        .unwrap();
    }
    db
}

#[test]
fn imports_actual_records_and_live_committed_wal_without_source_changes_or_replay() {
    let root = TempDir::new().unwrap();
    let mut opts = fixture(root.path());
    let _source = db_fixture(&opts.source_home, true);
    let db_bytes = fs::read(opts.source_home.join("paseo.db")).unwrap();
    let wal_bytes = fs::read(opts.source_home.join("paseo.db-wal")).unwrap();
    let shm_bytes = fs::read(opts.source_home.join("paseo.db-shm")).unwrap();
    opts.dry_run = true;
    let preview = migrate(&opts).unwrap();
    assert_eq!(
        (
            preview.projects,
            preview.workspaces,
            preview.worktrees,
            preview.agents
        ),
        (2, 2, 1, 3)
    );
    assert_eq!(
        (
            preview.timeline_items,
            preview.queued_held,
            preview.dispatching_held
        ),
        (1, 3, 1)
    );
    assert!(!preview.unsupported.is_empty());
    assert!(!opts.destination.exists());
    opts.dry_run = false;
    let report = migrate(&opts).unwrap();
    assert_eq!(preview.warnings, report.warnings);
    assert_eq!(
        fs::read(opts.source_home.join("paseo.db")).unwrap(),
        db_bytes
    );
    assert_eq!(
        fs::read(opts.source_home.join("paseo.db-wal")).unwrap(),
        wal_bytes
    );
    assert_eq!(
        fs::read(opts.source_home.join("paseo.db-shm")).unwrap(),
        shm_bytes
    );
    assert!(migrate(&opts).is_err());

    let target = Connection::open(&opts.destination).unwrap();
    let host: String = target
        .query_row("SELECT id FROM host", [], |r| r.get(0))
        .unwrap();
    assert_eq!(host, "srv_upstream");
    let state: (String, Option<String>, String) = target
        .query_row(
            "SELECT status,session_id,parent_id FROM agents WHERE id='agt_b'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(state, ("idle".into(), None, "agt_a".into()));
    let ws: (String, String) = target.query_row(
        "SELECT kind, json_extract(metadata,'$.worktreeRoot') FROM workspaces WHERE id='wks_source'", [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!(ws, ("worktree".into(), "/some/repo-branch".into()));
    let recovered: String = target
        .query_row(
            "SELECT workspace_id FROM agents WHERE id='agt_c'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(recovered, "wks_missing");
    let timeline: String = target
        .query_row(
            "SELECT json_extract(data,'$.text') FROM timeline WHERE agent_id='agt_a' AND seq=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(timeline, "before \u{1f680} after");
    let queued: (String, bool, String) = target
        .query_row(
            "SELECT prompt,held,dispatch FROM queue WHERE id='msg_shared'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(queued, ("first\0part".into(), true, "imported".into()));
    let originals: u32 = target
        .query_row(
            "SELECT count(*) FROM paseo_import_queue_metadata WHERE original_id_json=?1",
            [json!("msg_shared").to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(originals, 2);
    let claimable: u32 = target
        .query_row(
            "SELECT count(*) FROM queue WHERE held=0 AND dispatch='pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(claimable, 0);
    drop(target);

    let parked = rollback(&opts.destination).unwrap();
    assert!(!opts.destination.exists());
    assert!(parked.is_file());
    assert!(migrate(&opts).is_ok());
}

#[test]
fn refuses_unknown_schema_source_overlap_and_non_import_rollback() {
    let root = TempDir::new().unwrap();
    let mut opts = fixture(root.path());
    let db = db_fixture(&opts.source_home, false);
    db.execute(
        "UPDATE schema_versions SET version=5 WHERE module='timeline'",
        [],
    )
    .unwrap();
    drop(db);
    let error = migrate(&opts).unwrap_err().to_string();
    assert!(error.contains("unsupported Paseo timeline schema revision"));
    assert!(!opts.destination.exists());
    opts.destination = opts.source_home.join("target.db");
    assert!(
        migrate(&opts)
            .unwrap_err()
            .to_string()
            .contains("outside the Paseo home")
    );
    assert!(!opts.destination.exists());
    assert!(rollback(&opts.source_home.join("paseo.db")).is_err());
    assert!(opts.source_home.join("paseo.db").is_file());
    assert!(!opts.source_home.join("paseo.db-shm").exists());
}

#[test]
fn v1_timeline_schema_and_sidecar_refusal() {
    let root = TempDir::new().unwrap();
    let opts = fixture(root.path());
    let db = db_fixture(&opts.source_home, false);
    db.execute_batch(
        "UPDATE schema_versions SET version=1,min_reader_version=1 WHERE module='timeline';
                      ALTER TABLE timeline_scopes DROP COLUMN provider_switch;
                      ALTER TABLE timeline_scopes DROP COLUMN active_segment_start_seq;",
    )
    .unwrap();
    drop(db);
    assert_eq!(migrate(&opts).unwrap().timeline_items, 1);
    let sidecar = root.path().join("target.db-wal");
    fs::write(&sidecar, "test sidecar").unwrap();
    assert!(
        rollback(&opts.destination)
            .unwrap_err()
            .to_string()
            .contains("SQLite sidecars")
    );
    assert!(opts.destination.exists());
    assert!(sidecar.exists());
}
