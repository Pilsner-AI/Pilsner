#![cfg(unix)]
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
use tempfile::TempDir;

fn fixture(home: &Path) -> Connection {
    fs::create_dir(home.join("data")).unwrap();
    let db = Connection::open(home.join("data/pilsner.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE host(id TEXT); INSERT INTO host VALUES('srv_fixture');
         CREATE TABLE paseo_import_marker(format TEXT,host_id TEXT);
         INSERT INTO paseo_import_marker VALUES('pilsner-paseo-import-v1','srv_fixture');
         CREATE TABLE imports(source TEXT); INSERT INTO imports VALUES('pilsner-paseo-import-v1');
         CREATE TABLE workspaces(id TEXT PRIMARY KEY,cwd TEXT,archived INTEGER);
         INSERT INTO workspaces VALUES('wks_fixture','/synthetic',0),('wks_archived','/old',1);
         CREATE TABLE agents(id TEXT,workspace_id TEXT,archived INTEGER);
         INSERT INTO agents VALUES('agent_fixture','wks_fixture',0),('agent_archived','wks_archived',0);
         CREATE TABLE schedules(id TEXT PRIMARY KEY,config TEXT,enabled INTEGER,last_run INTEGER,next_run INTEGER);"
    ).unwrap();
    db
}

fn data(cadence: Value, target: Value) -> Value {
    json!({"format":"paseo-schedule-v1","name":"fixture","prompt":"reviewed-only",
        "cadence":cadence,"target":target,"sourceStatus":"active","sourceRunCount":7,
        "expiresAt":null,"maxRuns":null})
}

fn save(db: &Connection, id: &str, config: Value) {
    db.execute(
        "INSERT OR REPLACE INTO schedules VALUES (?1,?2,0,NULL,NULL)",
        params![id, config.to_string()],
    )
    .unwrap();
}

fn run(home: &Path, args: &[&str], success: bool) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_pilsner-automation"))
        .arg("--home")
        .arg(home)
        .arg("--cli")
        .arg(home.join("fixture-cli"))
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        result.status.success(),
        success,
        "{:?}: {}",
        args,
        String::from_utf8_lossy(&result.stderr)
    );
    if success {
        serde_json::from_slice(&result.stdout).unwrap()
    } else {
        json!(String::from_utf8_lossy(&result.stderr))
    }
}

#[test]
fn adoptions_are_reviewed_paused_idempotent_and_not_recreated_after_removal() {
    let home = TempDir::new().unwrap();
    let db = fixture(home.path());
    let mut config = data(
        json!({"type":"every","everyMs":15000}),
        json!({"type":"agent","agentId":"agent_fixture"}),
    );
    save(&db, "heartbeat", config.clone());
    let listing = run(home.path(), &["import", "list"], true);
    assert_eq!(listing[0]["status"], "ready");
    assert!(!listing.to_string().contains("reviewed-only"));
    assert!(!home.path().join("automation").exists());
    let review = run(home.path(), &["import", "review", "heartbeat"], true);
    assert_eq!(review["spec"]["trigger"]["seconds"], 15);
    let key = review["review_key"].as_str().unwrap();
    run(
        home.path(),
        &["import", "adopt", "heartbeat", "--review-key", "wrong"],
        false,
    );
    assert!(!home.path().join("automation").exists());
    config["prompt"] = json!("later revision");
    save(&db, "heartbeat", config.clone());
    run(
        home.path(),
        &["import", "adopt", "heartbeat", "--review-key", key],
        false,
    );
    let review = run(home.path(), &["import", "review", "heartbeat"], true);
    let key = review["review_key"].as_str().unwrap();
    let adopted = run(
        home.path(),
        &["import", "adopt", "heartbeat", "--review-key", key],
        true,
    );
    assert_eq!(adopted["schedule"]["enabled"], false);
    assert!(adopted["schedule"]["next_at"].is_null());
    assert!(adopted["schedule"]["last_run"].is_null());
    let id = adopted["schedule"]["id"].as_str().unwrap();
    let edited = run(
        home.path(),
        &["edit", id, "--prompt", "operator edit", "--seconds", "30"],
        true,
    );
    assert_eq!(edited["spec"]["trigger"]["seconds"], 30);
    let repeat = run(
        home.path(),
        &["import", "adopt", "heartbeat", "--review-key", key],
        true,
    );
    assert_eq!(repeat["already_adopted"], true);
    assert_eq!(repeat["schedule"]["spec"]["prompt"], "operator edit");
    assert_eq!(
        run(home.path(), &["list"], true).as_array().unwrap().len(),
        1
    );
    let resumed = run(home.path(), &["resume", id], true);
    assert!(resumed["next_at"].as_i64().is_some());
    run(home.path(), &["remove", id], false);
    run(home.path(), &["pause", id], true);
    run(home.path(), &["remove", id], true);
    assert_eq!(
        run(home.path(), &["import", "review", "heartbeat"], true)["status"],
        "removed"
    );
    run(
        home.path(),
        &["import", "adopt", "heartbeat", "--review-key", key],
        false,
    );
}

#[test]
fn utc_workspace_schedule_preserves_mode_model_and_title_and_rejects_unsupported_forms() {
    let home = TempDir::new().unwrap();
    let db = fixture(home.path());
    let cron = json!({"type":"cron","expression":"15 8 * * MON","timezone":"UTC"});
    let target = json!({"type":"new-agent","config":{"provider":"claude","cwd":"/synthetic",
        "modeId":"plan","model":"fixture-model","title":"Native title","isolation":"local",
        "thinkingOptionId":"high"}});
    let valid = data(cron, target.clone());
    save(&db, "weekday", valid.clone());
    for (id, path, value) in [
        ("timezone", "/cadence/timezone", json!("America/New_York")),
        ("worktree", "/target/config/isolation", json!("worktree")),
        ("limited", "/maxRuns", json!(1)),
        ("completed", "/sourceStatus", json!("completed")),
        (
            "unsupported-mode",
            "/target/config/modeId",
            json!("unsafe-mode"),
        ),
        ("unmapped", "/target/config/cwd", json!("/elsewhere")),
        (
            "invalid-thinking",
            "/target/config/thinkingOptionId",
            json!(" high "),
        ),
    ] {
        let mut change = valid.clone();
        *change.pointer_mut(path).unwrap() = value;
        save(&db, id, change);
        assert_eq!(
            run(home.path(), &["import", "review", id], true)["status"],
            "unsupported"
        );
    }
    save(
        &db,
        "milliseconds",
        data(json!({"type":"every","everyMs":1500}), target),
    );
    assert_eq!(
        run(home.path(), &["import", "review", "milliseconds"], true)["status"],
        "unsupported"
    );
    save(
        &db,
        "archived",
        data(
            json!({"type":"every","everyMs":1000}),
            json!({"type":"agent","agentId":"agent_archived"}),
        ),
    );
    assert_eq!(
        run(home.path(), &["import", "review", "archived"], true)["status"],
        "unsupported"
    );

    let review = run(home.path(), &["import", "review", "weekday"], true);
    assert_eq!(review["status"], "ready");
    assert_eq!(review["spec"]["target"]["id"], "wks_fixture");
    assert_eq!(review["spec"]["target"]["archive_on_finish"], true);
    assert_eq!(review["spec"]["target"]["thinking_option_id"], "high");
    let key = review["review_key"].as_str().unwrap();
    let adopted = run(
        home.path(),
        &["import", "adopt", "weekday", "--review-key", key],
        true,
    );
    let id = adopted["schedule"]["id"].as_str().unwrap();
    let fake = home.path().join("fixture-cli");
    fs::write(
        &fake,
        r#"#!/bin/sh
set -eu
test "$7" = agent.create
test "$#" -eq 8
test "$8" = -
cat > "$2/accepted"
printf '{"accepted":true}\n'
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!home.path().join("accepted").exists());
    run(home.path(), &["run-once", id], true);
    let args: Value =
        serde_json::from_slice(&fs::read(home.path().join("accepted")).unwrap()).unwrap();
    assert_eq!(args["workspaceId"], "wks_fixture");
    assert_eq!(args["provider"], "claude");
    assert_eq!(args["model"], "fixture-model");
    assert_eq!(args["modeId"], "plan");
    assert_eq!(args["thinkingOptionId"], "high");
    assert_eq!(args["title"], "Native title");
    assert_eq!(args["prompt"], "reviewed-only");
    assert_eq!(args["scheduleRun"], json!({"archiveOnFinish":true}));
    assert_eq!(run(home.path(), &["inspect", id], true)["enabled"], false);
}

#[test]
fn worktree_import_requires_one_active_git_source_and_omits_scheduled_runs() {
    let home = TempDir::new().unwrap();
    let db = fixture(home.path());
    // Older actual host schemas already have project identity; the run table
    // only appears in v17.
    db.execute_batch(
        "CREATE TABLE projects(id TEXT PRIMARY KEY,kind TEXT);
         INSERT INTO projects VALUES ('git_fixture','git'),('directory_fixture','directory');
         ALTER TABLE workspaces ADD COLUMN project_id TEXT;
         ALTER TABLE workspaces ADD COLUMN kind TEXT;
         UPDATE workspaces SET project_id='git_fixture',kind='local_checkout';
         INSERT INTO workspaces VALUES ('wks_plain','/plain',0,'directory_fixture','directory');",
    )
    .unwrap();
    let source = data(
        json!({"type":"every","everyMs":5000}),
        json!({"type":"new-agent","config":{
            "provider":"codex","cwd":"/synthetic","isolation":"worktree","archiveOnFinish":false
        }}),
    );
    save(&db, "tree", source.clone());
    let before_runs = run(home.path(), &["import", "review", "tree"], true);
    assert_eq!(before_runs["status"], "ready");
    assert_eq!(before_runs["spec"]["target"]["worktree"], true);
    assert_eq!(before_runs["spec"]["target"]["archive_on_finish"], false);
    db.execute_batch(
        "CREATE TABLE scheduled_workspaces(workspace_id TEXT PRIMARY KEY);
         INSERT INTO workspaces VALUES ('wks_run','/synthetic',0,'git_fixture','worktree');
         INSERT INTO scheduled_workspaces VALUES ('wks_run');
         INSERT INTO agents VALUES ('agent_run','wks_run',0);",
    )
    .unwrap();
    let review = run(home.path(), &["import", "review", "tree"], true);
    assert_eq!(before_runs, review);

    for (id, cwd) in [("not-git", "/plain"), ("archived-tree", "/old")] {
        let mut unsupported = source.clone();
        unsupported["target"]["config"]["cwd"] = json!(cwd);
        save(&db, id, unsupported);
        assert_eq!(
            run(home.path(), &["import", "review", id], true)["status"],
            "unsupported"
        );
    }
    save(
        &db,
        "existing-run",
        data(
            json!({"type":"every","everyMs":1000}),
            json!({"type":"agent","agentId":"agent_run"}),
        ),
    );
    assert_eq!(
        run(home.path(), &["import", "review", "existing-run"], true)["status"],
        "unsupported"
    );

    let key = review["review_key"].as_str().unwrap();
    db.execute_batch(
        "INSERT INTO workspaces VALUES ('wks_other','/synthetic',0,'git_fixture','local_checkout');",
    ).unwrap();
    assert_eq!(
        run(home.path(), &["import", "review", "tree"], true)["status"],
        "unsupported"
    );
    run(
        home.path(),
        &["import", "adopt", "tree", "--review-key", key],
        false,
    );
    assert!(!home.path().join("automation").exists());
    db.execute_batch(
        "DELETE FROM workspaces WHERE id='wks_other';
         UPDATE workspaces SET archived=1 WHERE id='wks_fixture';",
    )
    .unwrap();
    assert_eq!(
        run(home.path(), &["import", "review", "tree"], true)["status"],
        "unsupported"
    );
    db.execute_batch("UPDATE workspaces SET archived=0 WHERE id='wks_fixture';")
        .unwrap();

    let adopted = run(
        home.path(),
        &["import", "adopt", "tree", "--review-key", key],
        true,
    );
    assert_eq!(adopted["schedule"]["spec"], review["spec"]);
    assert_eq!(adopted["schedule"]["enabled"], false);
    assert!(adopted["schedule"]["next_at"].is_null());
    assert!(adopted["schedule"]["last_run"].is_null());
}

#[test]
fn old_review_keys_replay_only_an_existing_legacy_adoption() {
    let home = TempDir::new().unwrap();
    let db = fixture(home.path());
    let source = data(
        json!({"type":"every","everyMs":5000}),
        json!({"type":"new-agent","config":{
            "provider":"codex","cwd":"/synthetic","isolation":"local","archiveOnFinish":false
        }}),
    );
    save(&db, "legacy", source.clone());
    let body = source.to_string();
    let legacy = r#"{"name":"fixture","target":{"kind":"workspace_agent","id":"wks_fixture","provider":"codex","model":null,"mode_id":null,"title":null},"prompt":"reviewed-only","trigger":{"kind":"heartbeat","seconds":5}}"#;
    let mut hash = Sha256::new();
    for bytes in [
        b"pilsner-adoption-v1".as_slice(),
        b"srv_fixture",
        b"legacy",
        body.as_bytes(),
        legacy.as_bytes(),
    ] {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    let old_key = base16ct::lower::encode_string(&hash.finalize());

    let review = run(home.path(), &["import", "review", "legacy"], true);
    assert_eq!(review["status"], "ready");
    assert_eq!(review["spec"]["target"]["archive_on_finish"], false);
    assert_ne!(review["review_key"], old_key);
    run(
        home.path(),
        &["import", "adopt", "legacy", "--review-key", &old_key],
        false,
    );
    assert!(!home.path().join("automation").exists());

    // Recreate the original v2 adoption ledger. Read-only review must work
    // before the new service or an adoption replay upgrades it.
    fs::create_dir(home.path().join("automation")).unwrap();
    let ledger = Connection::open(home.path().join("automation/schedules.db")).unwrap();
    ledger
        .execute_batch(
            "CREATE TABLE schedules(id TEXT PRIMARY KEY,spec TEXT,enabled INTEGER,next_at INTEGER,
                                last_run TEXT,last_status TEXT,last_attempt_at INTEGER);
         CREATE TABLE imported_schedules(host_id TEXT,source_id TEXT,review_key TEXT,
                                         schedule_id TEXT,PRIMARY KEY(host_id,source_id));
         PRAGMA user_version=2;",
        )
        .unwrap();
    ledger
        .execute(
            "INSERT INTO schedules VALUES ('sch_legacy',?1,0,NULL,NULL,NULL,NULL)",
            [legacy],
        )
        .unwrap();
    ledger
        .execute(
            "INSERT INTO imported_schedules VALUES ('srv_fixture','legacy',?1,'sch_legacy')",
            [&old_key],
        )
        .unwrap();
    drop(ledger);

    let adopted = run(home.path(), &["import", "review", "legacy"], true);
    assert_eq!(adopted["status"], "adopted");
    assert!(
        adopted["schedule"]["spec"]["target"]
            .get("archive_on_finish")
            .is_none()
    );
    let result = run(
        home.path(),
        &["import", "adopt", "legacy", "--review-key", &old_key],
        true,
    );
    assert_eq!(result["already_adopted"], true);
    assert_eq!(result["schedule"]["id"], "sch_legacy");
    assert_eq!(result["schedule"]["spec"], adopted["schedule"]["spec"]);
}
