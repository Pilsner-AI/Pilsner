#![cfg(unix)]
use rusqlite::{Connection, params};
use serde_json::{Value, json};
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
        "modeId":"plan","model":"fixture-model","title":"Native title","isolation":"local"}});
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
printf '%s\n' "$8" > "$2/accepted"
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
    assert_eq!(args["title"], "Native title");
    assert_eq!(args["prompt"], "reviewed-only");
    assert_eq!(run(home.path(), &["inspect", id], true)["enabled"], false);
}
