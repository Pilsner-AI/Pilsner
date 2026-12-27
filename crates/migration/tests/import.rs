use pilsner_migration::{MigrationOptions, migrate, rollback};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::Digest;
use std::{fs, path::Path};
use tempfile::TempDir;

// Relevant columns of the identical schema revisions in the two pinned
// upstream releases. Populate exclusively with synthetic records.
const SOURCE_SQL: &str = include_str!("fixtures/source.sql");

fn write(root: &Path, path: &str, value: Value) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, value.to_string()).unwrap();
}

const SESSION: &str = "6c8cef78-38ba-4bc1-a006-b4787df0fb86";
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
        if id == "agt_a" {
            item["persistence"] =
                json!({"sessionId":SESSION,"nativeHandle":SESSION,"provider":"claude"});
            item["runtimeInfo"] = json!({"sessionId":SESSION,"provider":"claude"});
            item["config"]["modeId"] = json!("plan");
            item["config"]["thinkingOptionId"] = json!("high");
        } else if id == "agt_c" {
            item["persistence"] =
                json!({"sessionId":SESSION,"nativeHandle":SESSION,"provider":"codex"});
        }
        if let Some(ws) = ws {
            item["workspaceId"] = json!(ws);
        }
        if let Some(parent) = parent {
            item["labels"] = json!({"paseo.parent-agent-id":parent});
        }
        write(&source, file, item);
    }
    write(
        &source,
        "config.json",
        json!({
            "version":1,"daemon":{"listen":"127.0.0.1:7890","password":"excludedpassword"},
            "agents":{"providers":{
                "claude":{"enabled":false,"models":[{"id":"model-fixture","label":"excludedlabel","isDefault":true}],
                    "env":{"API_KEY":"excludedkey"},"command":["excludedprogram","excludedarg"]},
                "custom":{"extends":"acp","command":["excludedacp"]}
            }},
            "relay":{"url":"wss://excluded.example.test"}
        }),
    );
    write(
        &source,
        "schedules/fixture.json",
        json!({
            "id":"fixture","name":"Scheduled fixture","prompt":"synthetic scheduled work",
            "status":"active","cadence":{"type":"every","everyMs":1500},
            "target":{"type":"new-agent","config":{"provider":"claude","cwd":"/some/repo","modeId":"plan",
                "mcpServers":{"fixture":{"token":"excludedschedulekey"}},"providerOptions":{"secret":"excludedoption"}}},
            "createdAt":NOW,"updatedAt":NOW,"nextRunAt":NOW,"lastRunAt":null,
            "pausedAt":null,"expiresAt":null,"maxRuns":2,"runs":[{"output":"excludedrunlog"}]
        }),
    );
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
    db.execute(
        "UPDATE agent_message_queue_items SET attachments_json=?1,source_json=?2,provider_switch_json=?3,
            session_mode_json=?4,urgency='interrupt',held=1,unarchive=1,dispatch_attempted_at=?5,fingerprint_json=?6
         WHERE recipient_id='agt_a' AND seq=2",
        params![r#"[{"type":"file","path":"fixture.txt"}]"#,r#"{"kind":"schedule"}"#,
            r#"{"provider":"codex"}"#,r#""plan""#,NOW,r#""dedup-fixture""#],
    ).unwrap();
    db
}

#[test]
fn backfills_only_unstamped_agents_against_the_original_registry() {
    let root = TempDir::new().unwrap();
    let options = fixture(root.path());
    let source = &options.source_home;
    let base = root.path().join("unmounted");
    let nested = base.join("project");
    let sibling = base.join("project-elsewhere");
    let home = std::env::home_dir().unwrap();
    let workspace = |id: &str, cwd: &Path, created: &str, archived: bool| {
        json!({"workspaceId":id, "projectId":"prj_source", "kind":"directory",
               "cwd":cwd, "displayName":id, "createdAt":created,
               "archivedAt": archived.then_some(NOW)})
    };
    write(
        source,
        "projects/workspaces.json",
        json!([
            workspace("newer", &nested, "2026-02-01", false),
            workspace("archived", &nested, "2025-01-01", true),
            workspace("oldest_live", &nested, "2026-01-01", false),
            workspace("parent", &base, "2024-01-01", false),
            workspace("home", &home, "2023-01-01", false),
        ]),
    );
    for (id, cwd, owner) in [
        ("exact", nested.clone(), None),
        ("explicit", nested.clone(), Some("newer")),
        ("historic", nested.join("src"), None),
        ("deep", nested.join("src/lib"), None),
        ("other", sibling, None),
        ("unowned", home.join("outside-projects"), None),
    ] {
        write(
            source,
            &format!("agents/{id}.json"),
            json!({
                "id":id,"cwd":cwd,"workspaceId":owner,"provider":"codex","createdAt":NOW,
                "updatedAt":NOW,"lastStatus":"running","archivedAt":(id=="historic").then_some(NOW)
            }),
        );
    }
    let original = fixture_bytes(source);
    migrate(&options).unwrap();
    assert!(migrate(&options).unwrap().already_imported);
    assert_eq!(original, fixture_bytes(source));
    assert!(!base.exists());
    let db = Connection::open(&options.destination).unwrap();
    let owner = |id: &str| {
        db.query_row(
            "SELECT workspace_id FROM agents WHERE id=?1 AND status='closed'",
            [id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(owner("exact"), "oldest_live");
    assert_eq!(owner("explicit"), "newer");
    assert_eq!(owner("historic"), "archived");
    assert_eq!(owner("deep"), "oldest_live");
    assert_eq!(owner("other"), "parent");
    assert!(owner("unowned").starts_with("wks_paseo_"));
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
    assert_eq!(report.source_snapshot, preview.source_snapshot);
    assert_eq!(report.sessions_resumable, 1);
    assert_eq!(report.sessions_not_resumable, 2);
    assert_eq!(report.schedules_disabled, 1);
    assert_eq!(report.configuration_profiles, 1);
    assert_eq!(report.queue_orphans_held, 1);
    let before_reuse = fs::read(&opts.destination).unwrap();
    let reused = migrate(&opts).unwrap();
    assert!(reused.already_imported);
    assert_eq!(reused.source_snapshot, report.source_snapshot);
    assert_eq!(fs::read(&opts.destination).unwrap(), before_reuse);
    assert!(
        !pilsner_migration::report(&opts.destination).unwrap()["already_imported"]
            .as_bool()
            .unwrap()
    );
    let settings = pilsner_migration::configuration(&opts.destination).unwrap();
    assert_eq!(settings["listen"], "127.0.0.1:7890");
    assert_eq!(settings["providers"]["claude"]["disabled"], true);
    assert_eq!(
        settings["providers"]["claude"]["models"][0]["id"],
        "model-fixture"
    );
    assert!(!settings.to_string().contains("excluded"));
    assert!(!settings.to_string().contains("custom"));

    let target = Connection::open(&opts.destination).unwrap();
    // Publishing an import should not require another migration and full
    // backup on first open. Inactive source prompts have no delivery result.
    let ready: (i64, i64, i64, i64) = target
        .query_row(
            "SELECT user_version,min_reader,(SELECT count(*) FROM send_outcomes),
                    (SELECT count(*) FROM project_icons)
         FROM pragma_user_version,host",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(ready, (27, 27, 0, 0));
    let launch_count: i64 = target
        .query_row("SELECT count(*) FROM agent_environment", [], |r| r.get(0))
        .unwrap();
    assert_eq!(launch_count, 0);
    let structured: i64 = target
        .query_row(
            "SELECT count(*) FROM queue WHERE output_schema IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(structured, 0);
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
    let native: (String, String) = target
        .query_row(
            "SELECT session_id,mode_id FROM agents WHERE id='agt_a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(native, (SESSION.into(), "plan".into()));
    let schedule: (bool, Option<i64>, String) = target
        .query_row(
            "SELECT enabled,next_run,config FROM schedules WHERE id='fixture'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(!schedule.0 && schedule.1.is_none());
    let saved: serde_json::Value = serde_json::from_str(&schedule.2).unwrap();
    assert_eq!(saved["sourceStatus"], "active");
    assert_eq!(saved["cadence"]["everyMs"], 1500);
    assert_eq!(saved["sourceRunCount"], 1);
    assert!(!schedule.2.contains("excluded"));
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
    let thinking: String = target
        .query_row(
            "SELECT thinking_option_id FROM agents WHERE id='agt_a'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(thinking, "high");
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
    let raw:(String,String,String,String,bool)=target.query_row(
        "SELECT attachments_json,source_json,session_mode_json,provider_switch_json,original_held
            FROM paseo_import_queue_metadata WHERE recipient_id='agt_a' AND source_seq=2",
        [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))
    ).unwrap();
    assert_eq!(raw.0, r#"[{"type":"file","path":"fixture.txt"}]"#);
    assert_eq!(raw.1, r#"{"kind":"schedule"}"#);
    assert_eq!(raw.2, r#""plan""#);
    assert_eq!(raw.3, r#"{"provider":"codex"}"#);
    assert!(raw.4);
    let orphan: Option<String> = target
        .query_row(
            "SELECT queue_id FROM paseo_import_queue_metadata WHERE recipient_id='orphan'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphan, None);
    let next: i64 = target
        .query_row(
            "SELECT source_next_seq FROM paseo_import_queue_recipients WHERE recipient_id='orphan'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(next, 3);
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
    assert_eq!(fs::read(&parked).unwrap(), before_reuse);
    assert!(migrate(&opts).is_ok());
}

#[test]
fn imports_queue_and_timeline_ecmascript_strings_without_resuming_creation() {
    let root = TempDir::new().unwrap();
    let opts = fixture(root.path());
    let key = "fixture-interrupted-creation";
    let receipt_id =
        base16ct::lower::encode_string(&sha2::Sha256::digest(json!(["agent", key]).to_string()));
    write(
        &opts.source_home,
        &format!("creations/{receipt_id}.json"),
        json!({
            "fingerprint": base16ct::lower::encode_string(&sha2::Sha256::digest(b"{}")),
            "inFlight": "prompt",
            "snapshot": {
                "kind": "agent", "idempotencyKey": key, "revision": 1,
                "phase": "agent_ready", "error": null,
                "workspaceId": "wks_source", "agentId": "agt_a",
            }
        }),
    );
    let source = db_fixture(&opts.source_home, false);
    let raw_id = r#""zz-\udc00""#;
    let raw_text = concat!(
        r#""before\u0000\ud800 \\ud800 \n\"quoted\" "#,
        "\u{1f680}\""
    );
    source
        .execute(
            "UPDATE agent_message_queue_items SET id_json=?1,text_json=?2
             WHERE recipient_id='agt_a' AND seq=2",
            params![raw_id, raw_text],
        )
        .unwrap();
    let prefix = r#"{"item":{"type":"user_message","messageId":"history-1","text":"#;
    let suffix = format!(",\"timestamp\":\"{NOW}\",\"seqStart\":10,\"seqEnd\":10}}");
    let update_history = |db: &Connection, text: &str| {
        db.execute(
            "INSERT OR REPLACE INTO timeline_rows VALUES
             (1,10,10,NULL,10,NULL,1,NULL,1,'user_message',NULL,?1)",
            [format!("{prefix}{text}}}{suffix}")],
        )
        .unwrap();
    };
    update_history(&source, r#""bad \ud800 \u+123""#);
    drop(source);
    let malformed_source = fixture_bytes(&opts.source_home);
    assert!(
        format!("{:#}", migrate(&opts).unwrap_err()).contains("invalid JSON in Paseo timeline row")
    );
    assert!(!opts.destination.exists());
    assert_eq!(fixture_bytes(&opts.source_home), malformed_source);

    let source = Connection::open(opts.source_home.join("paseo.db")).unwrap();
    update_history(&source, raw_text);
    drop(source);
    let original_source = fixture_bytes(&opts.source_home);
    let report = migrate(&opts).unwrap();
    assert_eq!(
        (
            report.timeline_items,
            report.queued_held,
            report.dispatching_held,
            report.queue_orphans_held
        ),
        (2, 3, 1, 1)
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("in 1 timeline items"))
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("1 queued prompts with unpaired"))
    );
    let target = Connection::open(&opts.destination).unwrap();
    let content: String = target
        .query_row(
            "SELECT data FROM timeline WHERE agent_id='agt_a' AND seq=10",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let content: Value = serde_json::from_str(&content).unwrap();
    let display = "before\0\u{fffd} \\ud800 \n\"quoted\" \u{1f680}";
    assert_eq!(content["text"], display);
    let mut queue = target
        .prepare(
            "SELECT q.id,q.prompt,q.held,q.dispatch,m.source_seq,m.original_id_json,
                m.original_text_json,m.original_held,m.original_state,m.dispatch_attempted_at
         FROM queue q JOIN paseo_import_queue_metadata m ON q.id=m.queue_id
         WHERE q.agent_id='agt_a' ORDER BY q.ordinal",
        )
        .unwrap();
    let mut rows = queue.query([]).unwrap();
    let first = rows.next().unwrap().unwrap();
    assert!(first.get::<_, String>(0).unwrap().starts_with("msg_paseo_"));
    assert_eq!(first.get::<_, String>(1).unwrap(), display);
    assert!(first.get::<_, bool>(2).unwrap());
    assert_eq!(first.get::<_, String>(3).unwrap(), "imported");
    assert_eq!(first.get::<_, i64>(4).unwrap(), 2);
    assert_eq!(first.get::<_, String>(5).unwrap(), raw_id);
    assert_eq!(first.get::<_, String>(6).unwrap(), raw_text);
    assert!(first.get::<_, bool>(7).unwrap());
    assert_eq!(first.get::<_, String>(8).unwrap(), "dispatching");
    assert_eq!(first.get::<_, String>(9).unwrap(), NOW);
    let second = rows.next().unwrap().unwrap();
    assert_eq!(second.get::<_, String>(0).unwrap(), "msg_next");
    assert!(second.get::<_, bool>(2).unwrap());
    assert_eq!(second.get::<_, String>(3).unwrap(), "imported");
    assert_eq!(second.get::<_, i64>(4).unwrap(), 5);
    assert!(!second.get::<_, bool>(7).unwrap());
    assert!(rows.next().unwrap().is_none());
    let (next, receipts): (i64, i64) = target
        .query_row(
            "SELECT source_next_seq, (SELECT count(*) FROM wire_creations)
         FROM paseo_import_queue_recipients WHERE recipient_id='agt_a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((next, receipts), (9, 0));
    assert_eq!(fixture_bytes(&opts.source_home), original_source);
}

#[test]
fn rejected_ancestry_does_not_hide_imported_history_or_held_work() {
    let scratch = tempfile::tempdir().unwrap();
    let options = fixture(scratch.path());
    let source = &options.source_home;
    let template: Value =
        serde_json::from_slice(&fs::read(source.join("agents/agt_a.json")).unwrap()).unwrap();
    for (id, parent, server) in [
        ("agt_a", Some("missing-agent"), None),
        ("agt_c", Some("agt_a"), Some("foreign-server")),
        ("agt_d", Some("agt_e"), None),
        ("agt_e", Some("agt_d"), Some("srv_upstream")),
        ("agt_f", Some("agt_d"), Some("srv_upstream")),
        ("agt_g", None, Some("srv_upstream")),
        ("agt_h", Some("agt_h"), None),
    ] {
        let path = if id == "agt_c" {
            format!("agents/project-digest/{id}.json")
        } else {
            format!("agents/{id}.json")
        };
        let mut agent = template.clone();
        agent["id"] = json!(id);
        if id != "agt_a" {
            agent["persistence"] = Value::Null;
            agent["runtimeInfo"] = Value::Null;
        }
        let mut labels = json!({"fixture": "keep this label"});
        if let Some(parent) = parent {
            labels["paseo.parent-agent-id"] = json!(parent);
        }
        if let Some(server) = server {
            labels["paseo.parent-server-id"] = json!(server);
        }
        agent["labels"] = labels;
        write(source, &path, agent);
    }
    drop(db_fixture(source, false));
    let old_labels = fs::read(source.join("agents/agt_a.json")).unwrap();
    let report = migrate(&options).unwrap();
    assert!(report.warnings.iter().any(|warning| {
        warning == "Skipped 6 missing, external or invalid agent parent links (2 cyclic)"
    }));
    assert_eq!(
        fs::read(source.join("agents/agt_a.json")).unwrap(),
        old_labels
    );

    let target = Connection::open(&options.destination).unwrap();
    // Match the history directory's root filter: an orphan must pass both checks.
    let roots = target
        .prepare(
            r#"SELECT id FROM agents WHERE parent_id IS NULL
                  AND trim(coalesce(json_extract(labels,'$."paseo.parent-agent-id"'),''))=''
                  ORDER BY id"#,
        )
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        roots,
        ["agt_a", "agt_c", "agt_d", "agt_e", "agt_g", "agt_h"]
    );
    for id in roots {
        let labels: String = target
            .query_row("SELECT labels FROM agents WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&labels).unwrap(),
            json!({"fixture": "keep this label"})
        );
    }
    for (id, expected_parent) in [("agt_b", "agt_a"), ("agt_f", "agt_d")] {
        let parent: String = target
            .query_row("SELECT parent_id FROM agents WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(parent, expected_parent);
    }
    let work: (i64, i64) = target
        .query_row("SELECT
               (SELECT count(*) FROM timeline WHERE agent_id='agt_a'),
               (SELECT count(*) FROM queue WHERE agent_id='agt_a' AND held=1 AND dispatch='imported')",
             [], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();
    assert!(
        work.0 > 0 && work.1 > 0,
        "Recovered root has no imported history or held work"
    );
    assert_eq!(report.queued_held, 3);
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

#[test]
fn reimport_never_overwrites_a_populated_destination_or_a_different_snapshot() {
    let root = TempDir::new().unwrap();
    let opts = fixture(root.path());
    let db = db_fixture(&opts.source_home, false);
    drop(db);

    // A populated database without an import receipt is never adopted.
    let unrelated = Connection::open(&opts.destination).unwrap();
    unrelated
        .execute_batch("CREATE TABLE unrelated (data TEXT); INSERT INTO unrelated VALUES ('keep');")
        .unwrap();
    drop(unrelated);
    let unchanged = fs::read(&opts.destination).unwrap();
    assert!(
        migrate(&opts)
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );
    assert_eq!(fs::read(&opts.destination).unwrap(), unchanged);
    assert!(rollback(&opts.destination).is_err());
    fs::remove_file(&opts.destination).unwrap();

    let original = migrate(&opts).unwrap();
    let target = Connection::open(&opts.destination).unwrap();
    target
        .execute(
            "UPDATE agents SET title='User change after import' WHERE id='agt_a'",
            [],
        )
        .unwrap();
    drop(target);
    let newer = fs::read(&opts.destination).unwrap();
    let repeat = migrate(&opts).unwrap();
    assert!(repeat.already_imported);
    assert_eq!(repeat.source_snapshot, original.source_snapshot);
    assert_eq!(fs::read(&opts.destination).unwrap(), newer);

    let source_config = opts.source_home.join("config.json");
    let mut data = fs::read(&source_config).unwrap();
    data.push(b'\n');
    fs::write(&source_config, data).unwrap();
    assert!(
        migrate(&opts)
            .unwrap_err()
            .to_string()
            .contains("exact snapshot")
    );
    assert_eq!(fs::read(&opts.destination).unwrap(), newer);
    let parked = rollback(&opts.destination).unwrap();
    assert_eq!(fs::read(&parked).unwrap(), newer);
    assert!(!opts.destination.exists());
    let updated = migrate(&opts).unwrap();
    assert_ne!(updated.source_snapshot, original.source_snapshot);
}

#[test]
fn imports_workspace_and_agent_annotations_without_activating_helpers() {
    let root = TempDir::new().unwrap();
    let mut opts = fixture(root.path());
    let source = &opts.source_home;
    let catalog = "projects/workspace-labels.json";
    write(
        source,
        catalog,
        json!([
            {"name": "Needs Review", "color": "violet"},
            {"name": "Waiting", "color": "sky"},
        ]),
    );
    let workspace_path = "projects/workspaces.json";
    let mut workspaces: Value =
        serde_json::from_slice(&fs::read(source.join(workspace_path)).unwrap()).unwrap();
    workspaces[0]["title"] = json!("Renamed workspace");
    workspaces[0]["pinnedAt"] = json!(NOW);
    workspaces[0]["labels"] = json!([" needs  REVIEW ", "Needs Review", "Legacy"]);
    workspaces[0]["metadata"] = json!({"fixture": {"nested": [true, null, 42]}});
    let archived = json!({
        "workspaceId": "wks_archive", "projectId": "prj_source",
        "cwd": "/some/previous-checkout", "kind": "local_checkout",
        "displayName": "Archived checkout", "title": "Past review",
        "createdAt": NOW, "updatedAt": NOW, "archivedAt": NOW,
        "pinnedAt": null, "labels": ["Waiting"], "metadata": {"fixture": "archive"}
    });
    workspaces.as_array_mut().unwrap().push(archived);
    write(source, workspace_path, workspaces);

    for (path, private) in [
        ("agents/agt_a.json", false),
        ("agents/project-digest/agt_b.json", true),
    ] {
        let mut agent: Value =
            serde_json::from_slice(&fs::read(source.join(path)).unwrap()).unwrap();
        agent["internal"] = json!(private);
        agent["metadata"] = json!({"fixture": {"internal": private, "tags": ["one", "two"]}});
        write(source, path, agent);
    }

    let journal = "projects/workspace-labels.transaction.json";
    write(
        source,
        journal,
        json!({"phase": "committed",
            "beforeLabels": [{"name":"Stale before","color":"orange"}],
            "afterLabels": [{"name":"Stale after","color":"pink"}],
            "beforeWorkspaces": [{"workspaceId":"wks_source","labels":["Stale before"],"updatedAt":NOW}],
            "afterWorkspaces": [{"workspaceId":"wks_source","labels":["Stale after"],"updatedAt":NOW}]}),
    );
    opts.dry_run = true;
    let preview = migrate(&opts).unwrap();
    assert!(
        preview
            .warnings
            .iter()
            .any(|w| w.contains("without catalog definitions"))
    );
    assert!(!opts.destination.exists());
    opts.dry_run = false;
    let first = migrate(&opts).unwrap();
    assert_eq!(first.source_snapshot, preview.source_snapshot);

    let db = Connection::open(&opts.destination).unwrap();
    let labels = db
        .prepare("SELECT key,name,color FROM workspace_labels ORDER BY key")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        labels,
        vec![
            (
                String::from("needs review"),
                String::from("Needs Review"),
                String::from("violet"),
            ),
            (
                String::from("waiting"),
                String::from("Waiting"),
                String::from("sky")
            ),
        ]
    );
    let workspace = |id: &str| {
        let (archived, data): (bool, String) = db
            .query_row(
                "SELECT archived,metadata FROM workspaces WHERE id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        (archived, serde_json::from_str::<Value>(&data).unwrap())
    };
    let (archived, data) = workspace("wks_source");
    assert!(!archived);
    assert_eq!(data["worktreeRoot"], "/some/repo-branch");
    assert_eq!(data["title"], "Renamed workspace");
    assert_eq!(data["pinnedAt"], NOW);
    assert_eq!(data["labels"], json!(["Needs Review", "Legacy"]));
    assert_eq!(
        data["metadata"],
        json!({"fixture": {"nested": [true, null, 42]}})
    );
    let (archived, data) = workspace("wks_archive");
    assert!(archived);
    assert_eq!(data["title"], "Past review");
    assert!(data["pinnedAt"].is_null());
    assert_eq!(data["labels"], json!(["Waiting"]));
    assert_eq!(data["metadata"], json!({"fixture": "archive"}));

    for (id, private) in [("agt_a", false), ("agt_b", true)] {
        let (archived, internal, status, metadata): (bool, bool, String, String) = db
            .query_row(
                "SELECT archived,internal,status,metadata FROM agents WHERE id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (archived, internal, status.as_str()),
            (private, private, "idle")
        );
        assert_eq!(
            serde_json::from_str::<Value>(&metadata).unwrap(),
            json!({"fixture": {"internal": private, "tags": ["one", "two"]}})
        );
    }
    drop(db);
    assert!(migrate(&opts).unwrap().already_imported);
    write(
        source,
        catalog,
        json!([{"name": "Needs Review", "color": "amber"}]),
    );
    assert!(
        migrate(&opts)
            .unwrap_err()
            .to_string()
            .contains("exact snapshot")
    );
}

#[test]
fn recovers_prepared_workspace_label_transaction_without_modifying_source() {
    let root = TempDir::new().unwrap();
    let mut opts = fixture(root.path());
    let source = &opts.source_home;
    // Model the crash after writing the catalog and workspace updates, but
    // before committing the journal. Preserve unrelated current metadata.
    write(
        source,
        "projects/workspace-labels.json",
        json!([{"name":"Uncommitted","color":"orange"}]),
    );
    write(
        source,
        "projects/workspaces.json",
        json!([
            {"workspaceId":"wks_source","projectId":"prj_source","cwd":"/some/repo-branch/subdir",
                "kind":"worktree","displayName":"Checkout","title":"Keep current title",
                "pinnedAt":NOW,"labels":["Uncommitted"],"metadata":{"later":true}},
            {"workspaceId":"wks_clear","projectId":"prj_source","cwd":"/some/clear",
                "kind":"local_checkout","displayName":"Clear assignment","labels":["Uncommitted"]},
            {"workspaceId":"wks_other","projectId":"prj_source","cwd":"/some/other",
                "kind":"local_checkout","displayName":"Keep assignment","labels":["Original"]},
        ]),
    );
    write(
        source,
        "projects/workspace-labels.transaction.json",
        json!({
            "phase":"prepared",
            "beforeLabels":[{"name":"Original","color":"sky"}],
            "afterLabels":[{"name":"Uncommitted","color":"orange"}],
            "beforeWorkspaces":[
                {"workspaceId":"wks_source","labels":[" original "],"updatedAt":NOW},
                {"workspaceId":"wks_clear","updatedAt":NOW},
                {"workspaceId":"wks_removed","labels":["Original"],"updatedAt":NOW},
            ],
            "afterWorkspaces":[
                {"workspaceId":"wks_source","labels":["Uncommitted"],"updatedAt":NOW},
                {"workspaceId":"wks_clear","labels":["Uncommitted"],"updatedAt":NOW},
                {"workspaceId":"wks_removed","labels":["Uncommitted"],"updatedAt":NOW},
            ]
        }),
    );
    let before = fixture_bytes(source);
    opts.dry_run = true;
    let preview = migrate(&opts).unwrap();
    assert!(!opts.destination.exists());
    assert_eq!(fixture_bytes(source), before);
    opts.dry_run = false;
    let imported = migrate(&opts).unwrap();
    assert_eq!(imported.source_snapshot, preview.source_snapshot);
    assert_eq!(imported.warnings, preview.warnings);
    assert!(
        imported
            .warnings
            .iter()
            .any(|warning| warning
                .contains("Recovered a prepared Paseo workspace label transaction"))
    );

    let db = Connection::open(&opts.destination).unwrap();
    let labels = db
        .prepare("SELECT name,color FROM workspace_labels ORDER BY name")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        labels,
        vec![(String::from("Original"), String::from("sky"))]
    );
    let annotation = |id: &str| -> Value {
        let data: String = db
            .query_row("SELECT metadata FROM workspaces WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .unwrap();
        serde_json::from_str(&data).unwrap()
    };
    let restored = annotation("wks_source");
    assert_eq!(restored["labels"], json!(["Original"]));
    assert_eq!(restored["title"], "Keep current title");
    assert_eq!(restored["pinnedAt"], NOW);
    assert_eq!(restored["metadata"], json!({"later": true}));
    assert_eq!(annotation("wks_clear")["labels"], json!([]));
    assert_eq!(annotation("wks_other")["labels"], json!(["Original"]));
    assert!(
        db.query_row(
            "SELECT id FROM workspaces WHERE id='wks_removed'",
            [],
            |r| r.get::<_, String>(0)
        )
        .is_err()
    );
    drop(db);
    let target_before = fs::read(&opts.destination).unwrap();
    let retry = migrate(&opts).unwrap();
    assert!(retry.already_imported);
    assert_eq!(retry.warnings, imported.warnings);
    assert_eq!(fs::read(&opts.destination).unwrap(), target_before);
    assert_eq!(fixture_bytes(source), before);
}

#[test]
fn refuses_malformed_or_ambiguous_workspace_label_journal() {
    let root = TempDir::new().unwrap();
    let opts = fixture(root.path());
    for (journal, message) in [
        (
            json!({"phase":"prepared","afterLabels":[],"beforeWorkspaces":[],"afterWorkspaces":[]}),
            "invalid Paseo workspace label transaction",
        ),
        (
            json!({"phase":"future","beforeLabels":[],"afterLabels":[],"beforeWorkspaces":[],"afterWorkspaces":[]}),
            "invalid Paseo workspace label transaction",
        ),
        (
            json!({"phase":"prepared","beforeLabels":[],"afterLabels":[],"beforeWorkspaces":[
                {"workspaceId":"wks_source","labels":null,"updatedAt":NOW}],
                "afterWorkspaces":[]}),
            "invalid Paseo workspace label transaction",
        ),
        (
            json!({"phase":"prepared","beforeLabels":[],"afterLabels":[],"beforeWorkspaces":[
                {"workspaceId":"wks_source","labels":["First"],"updatedAt":NOW},
                {"workspaceId":"wks_source","labels":["Second"],"updatedAt":NOW}],
                "afterWorkspaces":[]}),
            "ambiguous Paseo workspace label undo target",
        ),
    ] {
        write(
            &opts.source_home,
            "projects/workspace-labels.transaction.json",
            journal,
        );
        let before = fixture_bytes(&opts.source_home);
        let error = migrate(&opts).unwrap_err().to_string();
        assert!(error.contains(message), "{error}");
        assert!(!opts.destination.exists());
        assert_eq!(fixture_bytes(&opts.source_home), before);
    }
}

#[test]
fn imports_project_rename_overrides_separately_from_reset_names() {
    let root = TempDir::new().unwrap();
    let opts = fixture(root.path());
    write(
        &opts.source_home,
        "projects/projects.json",
        json!([
            {
                "projectId": "prj_source", "rootPath": "/some/repo", "kind": "git",
                "displayName": "organization/repo", "customName": "  Sprint review  ",
            },
            {
                "projectId": "prj_reset", "rootPath": "/some/reset", "kind": "non_git",
                "displayName": "Reset fallback", "customName": null,
            },
            {
                "projectId": "prj_legacy", "rootPath": "/some/legacy", "kind": "non_git",
                "displayName": "Legacy fallback",
            },
            {
                "projectId": "prj_whitespace", "rootPath": "/some/whitespace", "kind": "non_git",
                "displayName": "Whitespace fallback", "customName": "\t \u{feff}",
            },
        ]),
    );
    migrate(&opts).unwrap();
    let db = Connection::open(&opts.destination).unwrap();
    let project = |id: &str| -> (String, Option<String>) {
        db.query_row(
            "SELECT name,custom_name FROM projects WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(
        project("prj_source"),
        ("organization/repo".into(), Some("Sprint review".into()))
    );
    assert_eq!(project("prj_reset"), ("Reset fallback".into(), None));
    assert_eq!(project("prj_legacy"), ("Legacy fallback".into(), None));
    assert_eq!(
        project("prj_whitespace"),
        ("Whitespace fallback".into(), None)
    );

    db.execute(
        "UPDATE projects SET custom_name=NULL WHERE id='prj_source'",
        [],
    )
    .unwrap();
    assert_eq!(project("prj_source"), ("organization/repo".into(), None));
    drop(db);
    assert!(migrate(&opts).unwrap().already_imported);
    let db = Connection::open(&opts.destination).unwrap();
    let names = db
        .query_row(
            "SELECT name,custom_name FROM projects WHERE id='prj_source'",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .unwrap();
    assert_eq!(names, ("organization/repo".into(), None));
}

#[test]
fn preserves_large_mixed_provider_history_and_holds_all_pending_work() {
    const HISTORY_ROWS: i64 = 32_000;
    const QUEUE_ROWS: i64 = 2_048;
    const CODEX: &str = "e906a091-a16c-411f-8aed-6b183d513fc9";
    const OPEN_CODE: &str = "ses_opencode_fixture";
    let root = TempDir::new().unwrap();
    let mut opts = fixture(root.path());
    let source = &opts.source_home;
    let cases = [
        (
            "agt_codex",
            "codex",
            CODEX,
            json!(CODEX),
            "codex",
            Some(CODEX),
        ),
        (
            "agt_open",
            "opencode",
            OPEN_CODE,
            json!(OPEN_CODE),
            "opencode",
            Some(OPEN_CODE),
        ),
        (
            "agt_pi",
            "pi",
            "pi_fixture",
            json!("/synthetic/provider/pi.jsonl"),
            "pi",
            None,
        ),
        (
            "agt_omp",
            "omp",
            "omp_fixture",
            json!({"sessionFile":"/synthetic/provider/omp.jsonl"}),
            "omp",
            None,
        ),
        (
            "agt_acp",
            "acp:fixture",
            "acp_fixture",
            json!("acp_fixture"),
            "acp:fixture",
            None,
        ),
        (
            "agt_mismatch",
            "opencode",
            OPEN_CODE,
            json!(OPEN_CODE),
            "codex",
            None,
        ),
    ];
    for (id, provider, session, handle, runtime_provider, _) in &cases {
        write(
            source,
            &format!("agents/{id}.json"),
            json!({
                "id": id, "cwd": "/some/repo-branch/subdir", "workspaceId": "wks_source",
                "provider": provider, "createdAt": NOW, "updatedAt": NOW,
                "lastStatus": "running", "resumeOnStartup": true,
                "persistence": {"sessionId": session, "nativeHandle": handle, "provider": provider},
                "runtimeInfo": {"sessionId": session, "provider": runtime_provider}
            }),
        );
    }
    let mut db = db_fixture(source, false);
    let tx = db.transaction().unwrap();
    let prompt = "synthetic pending queue payload ".repeat(128);
    let mut expected_history = 0;
    for (idx, (id, provider, ..)) in cases.iter().enumerate() {
        let scope = idx as i64 + 3;
        let count = HISTORY_ROWS / cases.len() as i64;
        expected_history += count;
        tx.execute(
            "INSERT INTO timeline_scopes(id,agent_id,epoch,next_seq,min_seq,active_count,active_max_seq_end,retirement_count)
             VALUES(?1,?2,'epoch',?3,1,?4,?4,0)",
            params![scope, id, count + 1, count],
        )
        .unwrap();
        let mut add = tx
            .prepare("INSERT INTO timeline_rows VALUES(?1,?2,?2,NULL,?2,NULL,1,NULL,0,'assistant_message',NULL,?3)")
            .unwrap();
        for seq in 1..=count {
            let record = json!({"timestamp":NOW, "provider":provider, "turnId":"synthetic-turn",
                "item":{"type":"assistant_message", "text":format!("history for {id} at {seq}")}});
            add.execute(params![scope, seq, record.to_string()])
                .unwrap();
        }
    }
    tx.execute(
        "UPDATE agent_message_queue_recipients SET next_seq=?1 WHERE recipient_id='agt_a'",
        [QUEUE_ROWS + 21],
    )
    .unwrap();
    {
        let mut add = tx
            .prepare(
                "INSERT INTO agent_message_queue_items VALUES
             ('agt_a',?1,?2,?3,?4,'[]',NULL,NULL,NULL,0,1,NULL,0,'queued',NULL,NULL)",
            )
            .unwrap();
        let text_json = json!(prompt).to_string();
        for seq in 20..20 + QUEUE_ROWS {
            add.execute(params![
                json!(format!("bulk_{seq}")).to_string(),
                seq,
                NOW,
                text_json
            ])
            .unwrap();
        }
    }
    // The later agent's genuine ID collides with the replacement for agt_b's
    // duplicate of agt_a's msg_shared. Preserve the genuine ID even though the
    // duplicate is encountered first during the data pass.
    let mut hash = sha2::Sha256::new();
    hash.update(b"agt_b");
    hash.update(5i64.to_be_bytes());
    hash.update(br#""msg_shared""#);
    let collision = format!(
        "msg_paseo_{}",
        base16ct::lower::encode_string(&hash.finalize()[..16])
    );
    tx.execute(
        "INSERT INTO agent_message_queue_recipients VALUES ('agt_open',2)",
        [],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO agent_message_queue_items VALUES
         ('agt_open',?1,1,?2,?3,'[]',NULL,NULL,NULL,0,1,NULL,0,'queued',NULL,NULL)",
        params![json!(collision).to_string(), NOW, r#""never run \ud800""#],
    )
    .unwrap();
    tx.commit().unwrap();
    drop(db);

    let before = fixture_bytes(source);
    opts.dry_run = true;
    let preview = migrate(&opts).unwrap();
    assert!(!opts.destination.exists());
    assert_eq!(fixture_bytes(source), before);
    opts.dry_run = false;
    let imported = migrate(&opts).unwrap();
    assert_eq!(preview.source_snapshot, imported.source_snapshot);
    assert_eq!(preview.warnings, imported.warnings);
    assert_eq!(imported.timeline_items as i64, expected_history + 1);
    assert_eq!(imported.queued_held as i64, QUEUE_ROWS + 4);
    assert_eq!(imported.dispatching_held, 1);
    assert_eq!(imported.queue_orphans_held, 1);
    assert_eq!(imported.sessions_resumable, 3);
    assert_eq!(imported.sessions_not_resumable, 6);

    let target = Connection::open(&opts.destination).unwrap();
    for (id, provider, session, _, _, expected_session) in cases {
        let (actual_provider, runtime_session, recorded_session, resumable, status): (
            String,
            Option<String>,
            String,
            bool,
            String,
        ) = target
            .query_row(
                "SELECT a.provider,a.session_id,m.session_id,m.resumable,a.status
             FROM agents a JOIN paseo_import_agent_metadata m ON m.agent_id=a.id WHERE a.id=?1",
                [id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(actual_provider, provider);
        assert_eq!(runtime_session.as_deref(), expected_session);
        assert_eq!(recorded_session, session);
        assert_eq!(resumable, expected_session.is_some());
        assert_eq!(status, "idle");

        let last = HISTORY_ROWS / 6;
        let (count, max): (i64, i64) = target
            .query_row(
                "SELECT count(*),max(seq) FROM timeline WHERE agent_id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((count, max), (last, last));
        let (saved_provider, text): (String, String) = target
            .query_row(
                "SELECT json_extract(data,'$.paseo.provider'),json_extract(data,'$.text')
             FROM timeline WHERE agent_id=?1 AND seq=?2",
                params![id, last],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(saved_provider, provider);
        assert_eq!(text, format!("history for {id} at {last}"));
    }
    let (active_agents, pending_queue, eligible_schedules): (i64, i64, i64) = target
        .query_row(
            "SELECT (SELECT count(*) FROM agents WHERE status<>'idle'),
                (SELECT count(*) FROM queue WHERE held<>1 OR dispatch<>'imported'),
                (SELECT count(*) FROM schedules WHERE enabled<>0 OR next_run IS NOT NULL)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (active_agents, pending_queue, eligible_schedules),
        (0, 0, 0)
    );
    let (genuine_id, genuine_raw_text, replacement_id): (String, String, String) = target
        .query_row(
            "SELECT original.queue_id, original.original_text_json, duplicate.queue_id
         FROM paseo_import_queue_metadata original, paseo_import_queue_metadata duplicate
         WHERE original.recipient_id='agt_open' AND duplicate.recipient_id='agt_b'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(genuine_id, collision);
    assert_eq!(genuine_raw_text, r#""never run \ud800""#);
    assert_eq!(replacement_id, format!("{collision}_1"));
    drop(target);
    let target_bytes = fs::read(&opts.destination).unwrap();
    assert!(migrate(&opts).unwrap().already_imported);
    assert_eq!(fs::read(&opts.destination).unwrap(), target_bytes);
    assert_eq!(fixture_bytes(source), before);
}

fn fixture_bytes(root: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    fn collect(
        root: &Path,
        dir: &Path,
        found: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
    ) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(root, &path, found);
            } else {
                found.insert(
                    path.strip_prefix(root).unwrap().into(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut files = std::collections::BTreeMap::new();
    collect(root, root, &mut files);
    files
}
