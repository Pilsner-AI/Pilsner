use anyhow::Result;
use pilsner_storage::Store;
use rusqlite::Connection;
use std::{fs, path::Path};

#[path = "../src/schema/legacy/mod.rs"]
mod schema;

fn original(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "wal_autocheckpoint", 0)?;
    db.execute_batch(include_str!("../src/schema/legacy/001-host.sql"))?;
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

type CatalogEntry = (String, String, String, Option<String>);

fn catalog(db: &Connection) -> Result<Vec<CatalogEntry>> {
    let mut statement =
        db.prepare("SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name")?;
    Ok(statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn seed_rows(db: &Connection) -> Result<Vec<(String, Vec<String>)>> {
    let mut result = Vec::new();
    for (kind, name, _, _) in catalog(db)? {
        if kind != "table" || name == "host" {
            continue;
        }
        let mut rows = db.prepare(&format!("SELECT * FROM \"{}\"", name.replace('"', "\"\"")))?;
        let columns = rows.column_count();
        let mut data = rows
            .query_map([], |row| {
                let values = (0..columns)
                    .map(|index| row.get::<_, rusqlite::types::Value>(index))
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(format!("{values:?}"))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        data.sort_unstable();
        result.push((name, data));
    }
    Ok(result)
}

fn verify_memory_search(db: &Connection) -> Result<()> {
    db.pragma_update(None, "foreign_keys", true)?;
    let insert = "INSERT INTO memory_records
        (id,workspace_id,scope,scope_id,title,body,created_at,updated_at)
        VALUES('m','w','workspace','w','orchard','plan','now','now')";
    assert!(db.execute(insert, []).is_err()); // No valid foreign key yet.
    db.execute_batch(
        "INSERT INTO projects(id,name,root,kind) VALUES('p','Fixture','/fixture','directory');
         INSERT INTO workspaces(id,project_id,name,cwd,kind)
            VALUES('w','p','Fixture','/fixture','directory');",
    )?;
    db.execute(insert, [])?;
    let matches = |term: &str| {
        db.query_row(
            "SELECT count(*) FROM memory_fts WHERE memory_fts MATCH ?1",
            [term],
            |row| row.get::<_, i64>(0),
        )
    };
    assert_eq!(matches("orchard")?, 1);
    db.execute("UPDATE memory_records SET title='library'", [])?;
    assert_eq!((matches("orchard")?, matches("library")?), (0, 1));
    db.execute("DELETE FROM workspaces WHERE id='w'", [])?;
    assert_eq!(matches("library")?, 0);
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    Ok(())
}

#[test]
fn fresh_schema_matches_upgraded_public_beta_and_existing_current() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fresh = dir.path().join("fresh.db");
    let fresh_backups = dir.path().join("fresh-backups");
    let fresh_id = Store::open_with_backups(&fresh, &fresh_backups)?.server_id()?;
    assert_eq!(
        Store::open_with_backups(&fresh, &fresh_backups)?.server_id()?,
        fresh_id
    );
    assert!(!fresh_backups.exists());
    let reference = Connection::open(&fresh)?;
    let current = schema::LEGACY_CEILING;
    assert_eq!(version(&reference)?, current);
    assert_eq!(
        reference.query_row("SELECT min_reader FROM host", [], |r| r.get::<_, i64>(0))?,
        current
    );

    for (name, before) in [("public-beta4", 37), ("current", current)] {
        let path = dir.path().join(format!("{name}.db"));
        let backups = dir.path().join(name);
        schema::host_at_version(&path, before)?;
        let historical = Connection::open(&path)?;
        let id: String = historical.query_row("SELECT id FROM host", [], |row| row.get(0))?;
        drop(historical);
        for _ in 0..2 {
            assert_eq!(Store::open_with_backups(&path, &backups)?.server_id()?, id);
        }
        if before == current {
            assert!(!backups.exists());
        } else {
            let copies = fs::read_dir(&backups)?.collect::<std::io::Result<Vec<_>>>()?;
            assert_eq!(copies.len(), 1);
            let copy = Connection::open(copies[0].path())?;
            assert_eq!(version(&copy)?, before);
            assert_eq!(
                copy.query_row("SELECT id FROM host", [], |r| r.get::<_, String>(0))?,
                id
            );
        }
        let migrated = Connection::open(&path)?;
        assert_eq!(version(&migrated)?, current);
        assert_eq!(catalog(&migrated)?, catalog(&reference)?);
        assert_eq!(seed_rows(&migrated)?, seed_rows(&reference)?);
        verify_memory_search(&migrated)?;
    }
    verify_memory_search(&reference)?;
    Ok(())
}

#[test]
fn unsupported_versions_and_malformed_host_identities_are_not_rebased() -> Result<()> {
    for (version, host) in [
        (0, "INSERT INTO host VALUES('legacy',1);"),
        (-1, "INSERT INTO host VALUES('legacy',1);"),
        (
            schema::LEGACY_CEILING + 1,
            "INSERT INTO host VALUES('future',1);",
        ),
        (37, "INSERT INTO host VALUES('future-reader',999);"),
        (37, "INSERT INTO host VALUES('invalid-reader',0);"),
        (37, "INSERT INTO host VALUES('first',1),('second',1);"),
        (37, ""),
    ] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.db");
        let db = Connection::open(&path)?;
        db.execute_batch("CREATE TABLE host(id TEXT PRIMARY KEY,min_reader INTEGER NOT NULL);")?;
        db.execute_batch(host)?;
        db.pragma_update(None, "user_version", version)?;
        drop(db);
        let original = fs::read(&path)?;
        assert!(
            Store::open(&path).is_err(),
            "accepted malformed host: {version}, {host}"
        );
        assert_eq!(fs::read(&path)?, original);
        assert!(!dir.path().join("backups").exists());
    }
    Ok(())
}
