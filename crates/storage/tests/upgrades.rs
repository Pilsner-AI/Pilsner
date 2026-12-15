use anyhow::Result;
use pilsner_storage::Store;
use rusqlite::Connection;
use std::{fs, path::Path};

fn original(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "wal_autocheckpoint", 0)?;
    db.execute_batch(include_str!("../src/001-host.sql"))?;
    db.execute_batch(
        "INSERT INTO host VALUES ('durable-host',1);
        INSERT INTO projects VALUES('p','committed-in-wal','/fixture','directory');",
    )?;
    Ok(db)
}

fn version(db: &Connection) -> Result<i64> {
    Ok(db.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

#[test]
fn published_backup_is_a_standalone_pre_upgrade_wal_snapshot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let old = original(&path)?;
    let backups = dir.path().join("history");
    let upgraded = Store::open_with_backups(&path, &backups)?;
    assert_eq!(upgraded.server_id()?, "durable-host");
    assert!(version(&old)? > 1);
    drop(upgraded);
    drop(old);
    drop(Store::open_with_backups(&path, &backups)?);
    let snapshots = fs::read_dir(&backups)?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(snapshots.len(), 1);
    let snapshot = snapshots[0].path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(snapshot.metadata()?.permissions().mode() & 0o077, 0);
    }
    let isolated = dir.path().join("restore.db");
    fs::copy(&snapshot, &isolated)?;
    let copy = Connection::open(&isolated)?;
    assert_eq!(version(&copy)?, 1);
    assert_eq!(
        copy.query_row("SELECT name FROM projects", [], |r| r.get::<_, String>(0))?,
        "committed-in-wal"
    );
    assert_eq!(
        copy.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
        "ok"
    );
    drop(copy);
    assert_eq!(Store::open(&isolated)?.server_id()?, "durable-host");
    Ok(())
}

#[test]
fn failed_backup_or_mid_migration_error_leaves_original_schema_intact() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let old = original(&path)?;
    let blocked = dir.path().join("blocked");
    fs::write(&blocked, "not a directory")?;
    assert!(Store::open_with_backups(&path, &blocked).is_err());
    assert_eq!(version(&old)?, 1);
    assert_eq!(fs::read_to_string(&blocked)?, "not a directory");
    // A conflict at step five must roll back steps two through four.
    old.execute_batch("CREATE TABLE rewinds(dummy TEXT)")?;
    assert!(Store::open(&path).is_err());
    assert_eq!(version(&old)?, 1);
    assert!(old.prepare("SELECT mode_id FROM agents").is_err());
    assert!(old.prepare("SELECT client_id FROM queue").is_err());
    old.execute_batch("DROP TABLE rewinds")?;
    drop(old);
    let restored = Store::open(&path)?;
    assert_eq!(restored.projects()?[0].name, "committed-in-wal");
    assert_eq!(fs::read_dir(dir.path().join("backups"))?.count(), 2);
    Ok(())
}

#[test]
fn truncated_database_never_becomes_a_new_host() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    fs::write(&path, [])?;
    assert!(Store::open(&path).is_err());
    assert_eq!(path.metadata()?.len(), 0);
    assert!(!dir.path().join("backups").exists());
    let orphan = dir.path().join("orphan.db");
    let wal = dir.path().join("orphan.db-wal");
    fs::write(&wal, b"retained")?;
    assert!(Store::open(&orphan).is_err());
    assert!(!orphan.exists());
    assert_eq!(fs::read(&wal)?, b"retained");
    Ok(())
}
