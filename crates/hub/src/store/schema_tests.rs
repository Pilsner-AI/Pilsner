use super::*;
use anyhow::Result;

const BOOTSTRAP: &str = "synthetic-hub-baseline-test";
const MARKER: &str = "CREATE TABLE pilsner_hub_schema_version (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK(singleton), version BIGINT NOT NULL)";

type CatalogRow = (String, String, String, Option<String>);

fn sqlite_catalog(path: &Path) -> Result<Vec<CatalogRow>> {
    let db = rusqlite::Connection::open(path)?;
    let mut query =
        db.prepare("SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name")?;
    Ok(query
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

#[test]
fn sqlite_baseline_matches_legacy_upgrade() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fresh = dir.path().join("fresh.db");
    let legacy = dir.path().join("legacy.db");
    let empty = dir.path().join("unversioned.db");
    for _ in 0..2 {
        drop(Store::open(&fresh, BOOTSTRAP)?);
    }
    let database = rusqlite::Connection::open(&legacy)?;
    database.execute_batch(include_str!("../schema.sql"))?;
    database.execute("INSERT INTO organizations VALUES('demo','Fixture',0)", [])?;
    drop(database);
    for _ in 0..2 {
        drop(Store::open(&legacy, BOOTSTRAP)?);
    }
    assert_eq!(sqlite_catalog(&fresh)?, sqlite_catalog(&legacy)?);
    for path in [&fresh, &legacy] {
        let db = rusqlite::Connection::open(path)?;
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
            VERSION
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    }
    assert_eq!(
        rusqlite::Connection::open(&legacy)?.query_row(
            "SELECT title FROM organizations WHERE id='demo'",
            [],
            |row| row.get::<_, String>(0),
        )?,
        "Fixture"
    );

    let database = rusqlite::Connection::open(&empty)?;
    database.execute_batch("CREATE TABLE keep(value TEXT)")?;
    assert!(Store::open(&empty, BOOTSTRAP).is_err());
    assert!(database.prepare("SELECT value FROM keep").is_ok());
    database.pragma_update(None, "user_version", VERSION + 1)?;
    assert!(Store::open(&empty, BOOTSTRAP).is_err());
    Ok(())
}

#[test]
#[ignore = "requires two disposable PostgreSQL databases: PILSNER_TEST_POSTGRES_URL and PILSNER_HUB_SCHEMA_COMPARE_URL"]
fn postgres_baseline_matches_legacy_upgrade() -> Result<()> {
    let fresh = std::env::var("PILSNER_TEST_POSTGRES_URL")?;
    let upgraded = std::env::var("PILSNER_HUB_SCHEMA_COMPARE_URL")?;
    assert_ne!(fresh, upgraded);
    for _ in 0..2 {
        drop(Store::open_postgres(&fresh, BOOTSTRAP)?);
    }
    let database = Connection::postgres(&upgraded)?;
    database.batch(MARKER)?;
    database.batch(include_str!("../schema_postgres.sql"))?;
    database.execute("INSERT INTO organizations VALUES('demo','Fixture',0)", [])?;
    for _ in 0..2 {
        drop(Store::open_postgres(&upgraded, BOOTSTRAP)?);
    }
    let new = Connection::postgres(&fresh)?;
    for db in [&database, &new] {
        let version: i64 = db.query_row(
            "SELECT version FROM pilsner_hub_schema_version",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(version, VERSION);
    }
    assert_eq!(
        database.query_row(
            "SELECT title FROM organizations WHERE id='demo'",
            [],
            |row| row.get::<String>(0)
        )?,
        "Fixture"
    );
    for sql in [
        "SELECT (to_jsonb(c) - ARRAY['table_catalog','character_set_catalog','collation_catalog',
                   'domain_catalog','udt_catalog','scope_catalog'])::text FROM information_schema.columns c
            WHERE table_schema=current_schema() ORDER BY table_name,ordinal_position",
        "SELECT rel.relname || ':' || con.conname || ':' || pg_get_constraintdef(con.oid)
            FROM pg_constraint con JOIN pg_class rel ON rel.oid=con.conrelid
            WHERE rel.relnamespace=current_schema()::regnamespace ORDER BY rel.relname,con.conname",
        "SELECT indexdef FROM pg_indexes WHERE schemaname=current_schema() ORDER BY indexname",
        "SELECT row_to_json(s)::text FROM pg_sequences s WHERE schemaname=current_schema()
            ORDER BY sequencename",
    ] {
        let rows = |db: &Connection| db.query(sql, [], |row| row.get::<String>(0));
        assert_eq!(rows(&new)?, rows(&database)?, "{sql}");
    }
    Ok(())
}
