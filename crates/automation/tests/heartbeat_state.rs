use pilsner_automation::{Limits, Spec, Store, Target, Trigger};
use rusqlite::Connection;
use tempfile::TempDir;

const OWNER: &str = "agt_owner";
const START: i64 = 1_000;

fn spec(name: &str) -> Spec {
    Spec {
        name: name.into(),
        prompt: "Fixture: private task details".into(),
        target: Target::Agent { id: OWNER.into() },
        trigger: Trigger::Cron {
            expression: "* * * * *".into(),
        },
    }
}

#[test]
fn lists_only_active_agent_targets_without_creating_state() -> anyhow::Result<()> {
    let home = TempDir::new()?;
    assert!(Store::active_heartbeats(home.path(), START)?.is_empty());
    assert!(!home.path().join("automation").exists());
    let mut store = Store::open(home.path())?;
    let active = store.add(spec("Active"), true, START)?;
    store.add(spec("Paused"), false, START)?;
    store.create_heartbeat(spec("Expired"), START, None, Some(10), "expiry")?;
    let (limited, _) = store.create(
        spec("Completed"),
        true,
        START,
        Limits {
            max_runs: Some(1),
            expires_at: None,
        },
        None,
    )?;
    let run = store.begin_manual(&limited.id, None, START + 1)?.unwrap();
    store.finish(run, None, START + 2)?;
    let mut workspace = spec("Workspace");
    workspace.target = Target::Workspace {
        id: "wks_fixture".into(),
        provider: "fixture".into(),
        model: None,
    };
    store.add(workspace, true, START)?;

    let rows = Store::active_heartbeats(home.path(), START + 10)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (
            &rows[0].id,
            rows[0].agent.as_str(),
            rows[0].name.as_str(),
            rows[0].created_at
        ),
        (&active.id, OWNER, "Active", START)
    );
    assert!(!format!("{rows:?}").contains("private task details"));
    Ok(())
}

#[test]
fn same_second_resume_and_real_edits_revoke_stops_but_replays_and_runs_do_not() -> anyhow::Result<()>
{
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let heartbeat = store.create_heartbeat(spec("Heartbeat"), START, None, None, "create")?;
    let read = || Store::active_heartbeats(home.path(), START).map(|mut rows| rows.remove(0));
    let initial = read()?;
    store.enable(&heartbeat.id, false, START)?;
    store.enable(&heartbeat.id, true, START)?;
    drop(store);

    let mut store = Store::open(home.path())?;
    let resumed = read()?;
    assert_ne!(resumed, initial);
    assert!(
        store
            .stop_active_heartbeat(&initial, START, || panic!("stale activation authorized"))
            .is_err()
    );

    let cadence = Trigger::Cron {
        expression: "*/2 * * * *".into(),
    };
    store.edit_heartbeat_cadence(
        &heartbeat.id,
        OWNER,
        cadence.clone(),
        START,
        "edit",
        &heartbeat.spec.prompt,
    )?;
    let edited = read()?;
    assert_ne!(edited, resumed);
    assert!(
        store
            .stop_active_heartbeat(&resumed, START, || panic!("stale edit authorized"))
            .is_err()
    );
    store.edit_heartbeat_cadence(
        &heartbeat.id,
        OWNER,
        cadence,
        START,
        "edit",
        &heartbeat.spec.prompt,
    )?;
    assert_eq!(read()?, edited);

    let run = store
        .begin_manual(&heartbeat.id, Some("manual"), START)?
        .unwrap();
    let blocked =
        store.stop_active_heartbeat(&edited, START, || panic!("authorized during dispatch"));
    assert!(blocked.unwrap_err().to_string().contains("dispatch.lock"));
    store.finish(run, None, START)?;
    assert_eq!(read()?, edited);

    let denied = store.stop_active_heartbeat(&edited, START, || anyhow::bail!("denied"));
    assert_eq!(denied.unwrap_err().to_string(), "denied");
    assert_eq!(read()?, edited);
    let mut other_agent = edited.clone();
    other_agent.agent = "agt_other".into();
    assert!(
        store
            .stop_active_heartbeat(&other_agent, START, || panic!("wrong agent authorized"))
            .is_err()
    );

    let refreshed = store.create_heartbeat(spec("Heartbeat"), START, None, None, "refresh")?;
    assert_eq!(refreshed.id, heartbeat.id);
    let current = read()?;
    assert_ne!(current, edited);
    store.create_heartbeat(spec("Heartbeat"), START, None, None, "refresh")?;
    assert_eq!(read()?, current);
    store.stop_active_heartbeat(&current, START, || Ok(()))?;
    assert!(Store::active_heartbeats(home.path(), START)?.is_empty());
    assert!(
        store
            .create_heartbeat(spec("Heartbeat"), START, None, None, "create")
            .is_err()
    );
    assert!(Store::active_heartbeats(home.path(), START)?.is_empty());
    Ok(())
}

fn v4_ledger(home: &TempDir) -> anyhow::Result<String> {
    let mut store = Store::open(home.path())?;
    let job = store.create_heartbeat(spec("Legacy"), START, None, None, "create-old")?;
    store.edit_heartbeat_cadence(
        &job.id,
        OWNER,
        job.spec.trigger.clone(),
        START,
        "edit-old",
        &job.spec.prompt,
    )?;
    drop(store);
    let db = Connection::open(home.path().join("automation/schedules.db"))?;
    db.execute_batch(
        "DROP INDEX active_heartbeat_directory;
         DROP TRIGGER heartbeat_changed;
         DROP TRIGGER heartbeat_registered;
         DROP TRIGGER heartbeat_spec_changed;
         ALTER TABLE schedules DROP COLUMN heartbeat_agent;
         ALTER TABLE schedules DROP COLUMN heartbeat_name;
         ALTER TABLE schedules DROP COLUMN heartbeat_generation;
         ALTER TABLE schedule_runs DROP COLUMN experiment_run_id;
         ALTER TABLE schedule_runs DROP COLUMN swarm_run_id;
         ALTER TABLE schedule_runs DROP COLUMN swarm_dispatch_token_hash;
         DROP TABLE hub_workflow_outcomes; DROP TABLE hub_swarm_reports;
         PRAGMA user_version=4;",
    )?;
    Ok(job.id)
}

#[test]
fn reads_v4_without_upgrade_and_snapshots_before_migrating_from_wal() -> anyhow::Result<()> {
    let home = TempDir::new()?;
    let id = v4_ledger(&home)?;
    let path = home.path().join("automation/schedules.db");
    let backups = home.path().join("automation/backups");
    let db = Connection::open(&path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "wal_autocheckpoint", 0)?;
    assert_eq!(
        db.execute(
            "UPDATE schedules SET created_at=?1 WHERE id=?2",
            (START + 1, &id)
        )?,
        1
    );
    let old = Store::active_heartbeats(home.path(), START)?.remove(0);
    assert_eq!((old.id.as_str(), old.created_at), (id.as_str(), START + 1));
    assert!(!backups.exists());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        4
    );

    let mut new = Store::open(home.path())?;
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        10
    );
    assert_eq!(
        Store::active_heartbeats(home.path(), START)?.as_slice(),
        std::slice::from_ref(&old)
    );
    let files = std::fs::read_dir(&backups)?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(files.len(), 1);
    let saved = files[0].path();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&backups)?.permissions().mode() & 0o077, 0);
        assert_eq!(std::fs::metadata(&saved)?.permissions().mode() & 0o077, 0);
    }
    let saved = Connection::open_with_flags(saved, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert_eq!(
        saved.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        4
    );
    assert_eq!(
        saved.query_row(
            "SELECT created_at FROM schedules WHERE id=?1",
            [&id],
            |row| row.get::<_, i64>(0)
        )?,
        START + 1
    );
    let replay = new.create_heartbeat(spec("Legacy"), START, None, None, "create-old")?;
    assert_eq!(replay.id, id);
    new.edit_heartbeat_cadence(
        &id,
        OWNER,
        replay.spec.trigger,
        START,
        "edit-old",
        &replay.spec.prompt,
    )?;
    assert_eq!(
        Store::active_heartbeats(home.path(), START)?.as_slice(),
        std::slice::from_ref(&old)
    );
    new.stop_active_heartbeat(&old, START, || Ok(()))?;
    assert!(Store::active_heartbeats(home.path(), START)?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_unprotected_backup_directory_blocks_upgrade() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = TempDir::new()?;
    let id = v4_ledger(&home)?;
    let path = home.path().join("automation/backups");
    std::fs::create_dir(&path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    let error = Store::open(home.path()).err().expect("upgrade refused");
    assert!(format!("{error:#}").contains("backup directory must be private"));
    assert_eq!(Store::active_heartbeats(home.path(), START)?[0].id, id);
    let db = Connection::open(home.path().join("automation/schedules.db"))?;
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        4
    );
    Ok(())
}

#[test]
fn reads_v2_without_migrating() -> anyhow::Result<()> {
    let home = TempDir::new()?;
    std::fs::create_dir(home.path().join("automation"))?;
    let db = Connection::open(home.path().join("automation/schedules.db"))?;
    db.execute_batch("CREATE TABLE schedules(id TEXT PRIMARY KEY,spec TEXT NOT NULL,
        enabled INTEGER NOT NULL,next_at INTEGER,last_run TEXT,last_status TEXT,last_attempt_at INTEGER);
        PRAGMA user_version=2;")?;
    db.execute(
        "INSERT INTO schedules VALUES('sch_legacy',?1,1,1020,NULL,NULL,1000)",
        [serde_json::to_string(&spec("Earlier"))?],
    )?;
    let rows = Store::active_heartbeats(home.path(), START)?;
    assert_eq!(rows[0].id, "sch_legacy");
    assert_eq!(rows[0].created_at, START);
    assert!(!home.path().join("automation/backups").exists());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        2
    );
    Ok(())
}
