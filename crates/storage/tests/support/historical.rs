//! Populate the pinned schema with real no-options creation receipts and queue rows.
#[path = "../../src/schema/legacy/mod.rs"]
mod schema;

use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

pub fn seeded(source: &Path, target: &Path, version: i64) -> Result<()> {
    schema::host_at_version(target, version)?;
    let mut db = Connection::open(target)?;
    db.pragma_update(None, "foreign_keys", true)?;
    db.execute("ATTACH DATABASE ?1 AS seed", [source.to_str().unwrap()])?;
    let tx = db.transaction()?;
    tx.execute("UPDATE main.host SET id=(SELECT id FROM seed.host)", [])?;
    for table in [
        "projects",
        "workspaces",
        "agents",
        "operations",
        "queue",
        "timeline",
    ] {
        let columns: String = tx.query_row(
            "SELECT group_concat(name) FROM pragma_table_info(?1, 'main')",
            [table],
            |row| row.get(0),
        )?;
        tx.execute(
            &format!("INSERT INTO main.{table} ({columns}) SELECT {columns} FROM seed.{table}"),
            [],
        )?;
    }
    tx.commit()?;
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        version
    );
    Ok(())
}

pub fn assert_current(db: &Connection) -> Result<()> {
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        schema::LEGACY_CEILING
    );
    assert_eq!(
        db.query_row("SELECT min_reader FROM host", [], |row| row
            .get::<_, i64>(0))?,
        schema::LEGACY_CEILING
    );
    Ok(())
}
