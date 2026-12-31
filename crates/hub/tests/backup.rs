use pilsner_hub::{
    model::Event,
    store::{NewCredential, Receipt, Report, Store, now_ms},
};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

const BOOTSTRAP: &str = "synthetic-recovery-bootstrap-token";
const ORG: &str = "recovery-fixture";
const WORKSPACE: &str = "synthetic";
const TRIGGER: &str = r#"
name: receipt
on:
  manual.run: {}
run:
  target: {workspace: synthetic}
  agent: {provider: fixture}
  prompt: "private fixture"
"#;

#[test]
fn sqlite_v30_upgrade_preserves_existing_receipts_without_creating_outcomes() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("hub.sqlite");
    let store = Store::open(&path, BOOTSTRAP).unwrap();
    let expected = seed(&store);
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "DROP TABLE workflow_notices; DROP TABLE workflow_outcomes; PRAGMA user_version=30;",
    )
    .unwrap();
    let upgraded = Store::open(&path, BOOTSTRAP).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        32
    );
    verify(&upgraded, expected);
    assert_eq!(
        db.query_row("SELECT count(*) FROM workflow_outcomes", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[derive(Serialize, Deserialize)]
struct Expected {
    worker: NewCredential,
    receipt: Receipt,
    run: String,
    lease: String,
    leased_at: i64,
    key: String,
}

fn seed(store: &Store) -> Expected {
    store.create_org(ORG, "Recovery fixture").unwrap();
    store
        .save_trigger(ORG, "receipt", TRIGGER, Some(0))
        .unwrap();
    let key = store.issue_key(ORG, vec!["activity".into()]).unwrap().token;
    let worker = store
        .enroll(ORG, "runner", [WORKSPACE.into()].into())
        .unwrap();
    let receipt = store
        .ingest(
            ORG,
            Some("receipt"),
            "pre-backup",
            Event::manual(None, String::new(), Default::default()),
        )
        .unwrap();
    let leased_at = now_ms();
    let issued = store
        .claim(&worker.id, &worker.token, leased_at)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.run_ids, std::slice::from_ref(&issued.run_id));
    Expected {
        worker,
        receipt,
        run: issued.run_id,
        lease: issued.lease_token,
        leased_at,
        key,
    }
}

fn verify(store: &Store, expected: Expected) {
    let duplicate = store
        .ingest(
            ORG,
            Some("receipt"),
            "pre-backup",
            Event::manual(None, String::new(), Default::default()),
        )
        .unwrap();
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.receipt_id, expected.receipt.receipt_id);
    assert_eq!(duplicate.run_ids, expected.receipt.run_ids);
    let run = store.activity(ORG, 10, 0, None).unwrap().runs.remove(0);
    assert_eq!(run["status"], "leased");
    drop(run);
    let worker = expected.worker;
    // Verify the restored lease without depending on container or disk timing.
    // Restore drills run in disposable databases before the operator starts Hub.
    store
        .report(
            &worker.id,
            &expected.run,
            &worker.token,
            Report {
                lease_token: expected.lease,
                status: "succeeded".into(),
                output: None,
                agent_id: None,
                session_available: false,
            },
            expected.leased_at,
        )
        .unwrap();
    let page = store.activity(ORG, 10, 0, None).unwrap();
    assert_eq!(page.runs[0]["status"], "succeeded");
    assert!(matches!(
        store.require_admin(&expected.key),
        Err(pilsner_hub::store::Fault::Unauthorized)
    ));
    assert!(store.require_admin(BOOTSTRAP).is_ok());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let app = pilsner_hub::http::router(pilsner_hub::http::AppState {
        store: store.clone(),
        integration: None,
    });
    use tower::ServiceExt;
    let response = runtime
        .block_on(
            app.oneshot(
                axum::http::Request::get(format!("/v1/organizations/{ORG}/activity"))
                    .header("authorization", format!("Bearer {}", expected.key))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            ),
        )
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert!(
        store
            .create_org("post-snapshot", "Absent from recovery")
            .is_ok()
    );
}

#[cfg(unix)]
fn run(args: &[&std::ffi::OsStr], password_marker: bool) -> std::process::Output {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_pilsner-hub"));
    command
        .args(args)
        .env_remove("PILSNER_HUB_BOOTSTRAP_TOKEN")
        .env_remove("PILSNER_HUB_POSTGRES_URL")
        .env_remove("PILSNER_HUB_DATABASE");
    if password_marker {
        command.env("PILSNER_HUB_POSTGRES_URL", "fixture-password-marker");
    }
    let result = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!stderr.contains("fixture-password-marker"));
    result
}

#[cfg(unix)]
#[test]
fn sqlite_cli_snapshots_live_wal_and_restores_before_migration() {
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let path = tmp.path().join("hub.sqlite");
    let snapshot = tmp.path().join("backup.sqlite");
    let dest = tmp.path().join("restored.sqlite");
    let store = Store::open(&path, BOOTSTRAP).unwrap();
    let state = seed(&store);
    let raw = rusqlite::Connection::open(&path).unwrap();
    // Simulate a snapshot taken just before a 21 -> 22 upgrade.
    raw.execute_batch("DROP TABLE workflow_notices; DROP TABLE workflow_outcomes; DROP INDEX runs_conversation; DROP INDEX hub_swarm_schedule_jobs; ALTER TABLE runs DROP COLUMN swarm_schedule; ALTER TABLE runs DROP COLUMN experiment_schedule; ALTER TABLE runs DROP COLUMN conversation_key; PRAGMA user_version=21;").unwrap();
    assert!(
        fs::metadata(tmp.path().join("hub.sqlite-wal"))
            .unwrap()
            .len()
            > 0
    );
    let backup = [
        OsStr::new("--database"),
        path.as_os_str(),
        OsStr::new("--backup-to"),
        snapshot.as_os_str(),
    ];
    let first = run(&backup, false);
    assert!(
        first.status.success(),
        "snapshot failed: {:?}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        fs::metadata(&snapshot).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!tmp.path().join("backup.sqlite-wal").exists());
    let bytes = fs::read(&snapshot).unwrap();
    assert!(!run(&backup, false).status.success());
    assert_eq!(fs::read(&snapshot).unwrap(), bytes);
    store.create_org("post-snapshot", "Only in source").unwrap();

    let restore = [
        OsStr::new("--database"),
        dest.as_os_str(),
        OsStr::new("--restore-from"),
        snapshot.as_os_str(),
    ];
    let orphan = tmp.path().join("restored.sqlite-wal");
    fs::write(&orphan, "synthetic stale journal").unwrap();
    assert!(!run(&restore, false).status.success());
    assert!(!dest.exists());
    assert_eq!(
        fs::read_to_string(&orphan).unwrap(),
        "synthetic stale journal"
    );
    fs::remove_file(&orphan).unwrap();
    assert!(!run(&restore, true).status.success());
    assert!(run(&restore, false).status.success());
    assert!(!run(&restore, false).status.success());
    let version = |db: &Path| {
        rusqlite::Connection::open(db)
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(version(&snapshot), 21);
    assert_eq!(version(&dest), 21);
    let restored = Store::open(&dest, BOOTSTRAP).unwrap();
    assert_eq!(version(&dest), 32);
    assert_eq!(version(&path), 21);
    verify(&restored, state);

    let truncated = tmp.path().join("truncated.sqlite");
    fs::write(&truncated, &bytes[..48]).unwrap();
    let refused = tmp.path().join("refused.sqlite");
    assert!(
        !run(
            &[
                OsStr::new("--database"),
                refused.as_os_str(),
                OsStr::new("--restore-from"),
                truncated.as_os_str()
            ],
            false
        )
        .status
        .success()
    );
    assert!(!refused.exists());
}

#[test]
#[ignore = "requires a disposable PostgreSQL database and backup fixture state"]
fn postgres_backup_seed_v21() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    let store = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    let state = seed(&store);
    postgres::Client::connect(&dsn, postgres::NoTls)
        .unwrap()
        .batch_execute(
            "DROP TABLE workflow_notices; DROP TABLE workflow_outcomes; DROP INDEX runs_conversation; DROP INDEX hub_swarm_schedule_jobs; ALTER TABLE runs DROP COLUMN swarm_schedule; ALTER TABLE runs DROP COLUMN experiment_schedule; ALTER TABLE runs DROP COLUMN conversation_key;
         UPDATE pilsner_hub_schema_version SET version=21 WHERE singleton=TRUE;",
        )
        .unwrap();
    fs::write(
        std::env::var_os("PILSNER_HUB_BACKUP_FIXTURE_STATE").unwrap(),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "requires a restored disposable PostgreSQL database and backup fixture state"]
fn postgres_backup_restores_leases_receipts_and_migrates() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    let state = serde_json::from_slice(
        &fs::read(std::env::var_os("PILSNER_HUB_BACKUP_FIXTURE_STATE").unwrap()).unwrap(),
    )
    .unwrap();
    let mut raw = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
    let version = |raw: &mut postgres::Client| {
        raw.query_one(
            "SELECT version FROM pilsner_hub_schema_version WHERE singleton=TRUE",
            &[],
        )
        .unwrap()
        .get::<_, i64>(0)
    };
    assert_eq!(version(&mut raw), 21);
    let store = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    assert_eq!(version(&mut raw), 32);
    verify(&store, state);
}
