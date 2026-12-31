# Host storage schema

Fresh host databases create the schema 58 baseline in one transaction with
the host identity. The baseline is the canonical SQLite catalog from an empty
host upgraded through schema 58. It neither steps through the old versions
nor creates an upgrade backup. FTS5 creates its own shadow tables; the
baseline includes the initial sequence row left by migration 49.

An existing database is never recreated or stamped with the baseline.
Versions 1 through 57 use the frozen SQL in `src/schema/legacy/` and receive a
validated, standalone backup before any migration. The writer transaction
rolls back on a failed step. Existing schema 58 homes open without migration
or a new backup. Hosts advertising unsupported schema or reader versions,
missing or malformed identities, and existing unversioned files are refused.
Restoring an older app after a schema upgrade requires its pre-upgrade backup
as before; this baseline does not change the schema or minimum reader.

When adding a schema change, leave both the baseline and the legacy SQL
unchanged. Add the next step after 58, run it for fresh and existing homes,
and keep the full upgrade inside the preflight and backup boundary. Advance
the target schema and minimum reader as needed. Extend the upgrade fixture
with a meaningful row or behavior test for each delta, and compare the full
`sqlite_schema` catalog and initialized rows between fresh and upgraded
files. Include constraint and trigger behavior, not just object names; for
FTS, exercise insert, update, and delete.

This baseline covers the host SQLite database only. The automation journal,
host links, Hub SQLite/PostgreSQL and import databases have independent
schemas. Client caches and commercial service databases are separate as well.
