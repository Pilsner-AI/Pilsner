use anyhow::{Result, ensure};
use rusqlite::{Connection, Transaction};

const BASELINE_VERSION: i64 = legacy::LEGACY_CEILING;
pub(crate) const SCHEMA_VERSION: i64 = BASELINE_VERSION;

// Only existing pre-baseline files use these steps.
#[path = "schema/legacy/mod.rs"]
mod legacy;
#[cfg(test)]
pub(crate) use legacy::host_at_version;
pub(crate) use legacy::migrate_host;

pub(crate) fn initialize_host(tx: &Transaction<'_>, id: &str) -> Result<()> {
    let objects: i64 = tx.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'",
        [],
        |row| row.get(0),
    )?;
    ensure!(objects == 0, "unrecognized database; refusing to overwrite");
    tx.execute_batch(include_str!("schema-v58.sql"))?;
    ensure!(
        tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?
            == BASELINE_VERSION,
        "incomplete host baseline"
    );
    tx.execute(
        "INSERT INTO host(id,min_reader) VALUES(?1,?2)",
        (id, BASELINE_VERSION),
    )?;
    validate_host_reader(tx)
}

pub(crate) fn validate_host_reader(db: &Connection) -> Result<()> {
    let mut statement = db.prepare("SELECT id,min_reader FROM host LIMIT 2")?;
    let mut rows = statement.query([])?;
    let row = rows
        .next()?
        .ok_or_else(|| anyhow::anyhow!("missing host identity"))?;
    let id: String = row.get(0)?;
    let reader: i64 = row.get(1)?;
    ensure!(
        !id.is_empty() && rows.next()?.is_none(),
        "invalid host identity"
    );
    ensure!(reader >= 1, "invalid minimum host reader {reader}");
    ensure!(reader <= SCHEMA_VERSION, "database needs reader {reader}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_identity_seed_rolls_back_fresh_schema() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        assert!(initialize_host(&tx, "").is_err());
        drop(tx);
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
            0
        );
        assert!(!db.prepare("SELECT 1 FROM sqlite_schema")?.exists([])?);
        let tx = db.transaction()?;
        initialize_host(&tx, "retry")?;
        tx.commit()?;
        Ok(())
    }
}
