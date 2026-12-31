use anyhow::{Context, Result};
use chrono::Utc;
use pilsner_automation::{Limits, Spec, Store, Target, Trigger, local_cli::LocalCli};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{fs, time::Duration};
use tempfile::TempDir;

const RUN_ID: &str = "swarmrun_53f60942c8764865a76691b587c7e123";

fn spec() -> Spec {
    Spec {
        name: "Scheduled Swarm".into(),
        target: Target::Swarm {
            swarm_id: "swarm_pinned".into(),
            workspace_id: "workspace_pinned".into(),
            target_host_id: "host_pinned".into(),
            policy_revision: 7,
            definition_digest: "cd".repeat(32),
        },
        prompt: String::new(),
        trigger: Trigger::Heartbeat { seconds: 60 },
    }
}

fn limits(now: i64) -> Limits {
    Limits {
        max_runs: Some(2),
        expires_at: Some(now + 600),
    }
}

#[test]
fn swarm_schedule_requires_pinned_scope_promptless_cadence_and_finite_limits() -> Result<()> {
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let now = Utc::now().timestamp();
    let limits = limits(now);
    for bad in [None, Some(0), Some(33)] {
        assert!(
            store
                .create(
                    spec(),
                    true,
                    now,
                    Limits {
                        max_runs: bad,
                        ..limits
                    },
                    None
                )
                .is_err()
        );
    }
    for bad in [
        None,
        Some(now),
        Some(now - 1),
        Some(now + 60),
        Some(now + 30 * 86400 + 1),
    ] {
        assert!(
            store
                .create(
                    spec(),
                    true,
                    now,
                    Limits {
                        expires_at: bad,
                        ..limits
                    },
                    None
                )
                .is_err()
        );
    }
    for bad in [
        Spec {
            prompt: "do work".into(),
            ..spec()
        },
        Spec {
            trigger: Trigger::Heartbeat { seconds: 59 },
            ..spec()
        },
    ] {
        assert!(store.create(bad, true, now, limits, None).is_err());
    }
    let mut bad_digest = spec();
    if let Target::Swarm {
        definition_digest, ..
    } = &mut bad_digest.target
    {
        *definition_digest = "CD".repeat(32);
    }
    assert!(store.create(bad_digest, true, now, limits, None).is_err());

    let long = Spec {
        name: "s".repeat(256),
        ..spec()
    };
    assert_eq!(
        store.create(long.clone(), false, now, limits, None)?.0.spec,
        long
    );
    let (job, _) = store.create(spec(), false, now, limits, None)?;
    assert!(
        store
            .edit(&job.id, Some("Rename".into()), None, None, now)
            .is_err()
    );
    assert!(
        store
            .edit(&job.id, None, Some("Prompt".into()), None, now)
            .is_err()
    );
    assert_eq!(store.get(&job.id)?.spec, spec());
    Ok(())
}

#[test]
fn keyed_swarm_manual_dispatch_consumes_exact_scope_and_replays_only_confirmed_receipts()
-> Result<()> {
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let now = Utc::now().timestamp();
    let limits = limits(now);
    let (job, _) = store.create(spec(), false, now, limits, None)?;
    let invocation = store.begin_manual(&job.id, Some("first"), now)?.unwrap();
    let key = invocation.key.clone();
    let token = invocation.dispatch_token().unwrap().to_owned();
    assert!(!key.contains(&token));
    let (action, args) = invocation.schedule.spec.request();
    assert_eq!(action, "swarm.schedule.dispatch");
    assert_eq!(
        args,
        json!({"swarmId":"swarm_pinned","workspaceId":"workspace_pinned","targetHostId":"host_pinned",
            "policyRevision":7,"definitionDigest":"cd".repeat(32)})
    );
    for (field, value) in [
        ("swarmId", json!("other")),
        ("workspaceId", json!("other")),
        ("targetHostId", json!("other")),
        ("policyRevision", json!(8)),
        ("definitionDigest", json!("ab".repeat(32))),
        ("prompt", json!("inject")),
    ] {
        let mut wrong = args.clone();
        wrong[field] = value;
        assert!(Store::swarm_dispatch(home.path(), &key, &token, &wrong).is_err());
    }
    assert!(Store::swarm_dispatch(home.path(), &key, &"0".repeat(32), &args).is_err());
    assert!(Store::swarm_dispatch(home.path(), "forged-key", &token, &args).is_err());
    assert!(Store::experiment_dispatch(home.path(), &key, &token, &args).is_err());
    assert_eq!(
        Store::swarm_dispatch(home.path(), &key, &token, &args)?,
        limits.expires_at
    );
    assert!(Store::swarm_dispatch(home.path(), &key, &token, &args).is_err());
    store.finish(invocation, Some(&json!({"swarmRunId":RUN_ID})), now + 1)?;

    let uncertain = store.begin_manual(&job.id, Some("lost"), now + 2)?.unwrap();
    let lost_key = uncertain.key.clone();
    let lost_token = uncertain.dispatch_token().unwrap().to_owned();
    Store::swarm_dispatch(home.path(), &lost_key, &lost_token, &args)?;
    drop(uncertain); // The host may have started a run before the scheduler stopped.
    drop(store);
    let mut store = Store::open(home.path())?;
    assert!(
        store
            .begin_manual(&job.id, Some("first"), now + 3)?
            .is_none()
    );
    let error = store
        .begin_manual(&job.id, Some("lost"), now + 3)
        .err()
        .unwrap();
    assert!(error.to_string().contains("was not retried"));
    assert!(Store::swarm_dispatch(home.path(), &lost_key, &lost_token, &args).is_err());
    let runs = store.runs(&job.id)?;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].status, "unknown");
    assert_eq!(runs[0].swarm_run_id, None);
    assert_eq!(runs[1].status, "accepted");
    assert_eq!(runs[1].swarm_run_id.as_deref(), Some(RUN_ID));
    assert_eq!(runs[1].experiment_run_id, None);
    assert_eq!(runs[1].workspace_id.as_deref(), Some("workspace_pinned"));
    assert_eq!(store.get(&job.id)?.run_count, 2);
    Ok(())
}

#[test]
fn swarm_deadline_is_checked_again_when_claiming_and_at_each_reservation() -> Result<()> {
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let now = Utc::now().timestamp();
    // Simulate a delay in the CLI after the scheduler reserved the invocation.
    let (job, _) = store.create(
        spec(),
        false,
        now - 120,
        Limits {
            max_runs: Some(2),
            expires_at: Some(now),
        },
        None,
    )?;
    let invocation = store.begin_manual(&job.id, Some("old"), now - 1)?.unwrap();
    let error = Store::swarm_dispatch(
        home.path(),
        &invocation.key,
        invocation.dispatch_token().unwrap(),
        &spec().request().1,
    )
    .unwrap_err();
    assert!(error.to_string().contains("expired"));
    store.finish(invocation, None, now)?;
    assert!(store.begin_manual(&job.id, Some("new"), now).is_err());
    assert!(store.enable(&job.id, true, now).is_err());
    assert_eq!(store.runs(&job.id)?[0].status, "unknown");
    Ok(())
}

#[test]
fn invalid_or_unclaimed_swarm_receipts_are_durably_unknown() -> Result<()> {
    let home = TempDir::new()?;
    let now = Utc::now().timestamp();
    let mut store = Store::open(home.path())?;
    let (job, _) = store.create(
        spec(),
        false,
        now,
        Limits {
            max_runs: Some(8),
            ..limits(now)
        },
        None,
    )?;
    for (i, invalid) in [
        json!({"experimentRunId":RUN_ID}),
        json!({"swarmRunId":null}),
        json!({"swarmRunId":"swarmrun_53F60942c8764865a76691b587c7e123"}),
        json!({"swarmRunId":"swarmrun_53f6"}),
        json!({"swarmRunId":"exprun_53f60942c8764865a76691b587c7e123"}),
        json!({"swarmRunId":RUN_ID, "unexpected":true}),
        json!({"swarmRunId":RUN_ID}),
    ]
    .iter()
    .enumerate()
    {
        let request = format!("manual-{i}");
        let invocation = store.begin_manual(&job.id, Some(&request), now)?.unwrap();
        if *invalid != json!({"swarmRunId":RUN_ID}) {
            Store::swarm_dispatch(
                home.path(),
                &invocation.key,
                invocation.dispatch_token().unwrap(),
                &spec().request().1,
            )?;
        }
        let error = store
            .finish(invocation, Some(invalid), now + 1)
            .unwrap_err();
        assert!(error.to_string().contains("invalid swarm schedule receipt"));
        assert_eq!(store.get(&job.id)?.last_status.as_deref(), Some("unknown"));
        assert!(
            store
                .begin_manual(&job.id, Some(&request), now + 2)
                .is_err()
        );
    }
    assert!(
        store
            .runs(&job.id)?
            .iter()
            .all(|r| r.status == "unknown" && r.swarm_run_id.is_none())
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn timer_dispatch_uses_private_local_contract_and_persists_confirmed_swarm_receipt()
-> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = TempDir::new()?;
    let executable = home.path().join("fixture");
    fs::write(
        &executable,
        format!(
            r#"#!/bin/sh
set -eu
test "$#" -eq 8
test "$1" = "--home"
test "$3" = "--json"
test "$4" = "--key"
test "$6" = "rpc"
test "$7" = "swarm.schedule.dispatch"
test "$8" = "-"
cat > "$2/pending"
printf '%s' "$5" > "$2/pending-key"
mv "$2/pending-key" "$2/ready"
while test ! -f "$2/claimed"; do sleep 0.02; done
printf '%s' '{{"swarmRunId":"{RUN_ID}"}}'
"#
        ),
    )?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    let mut store = Store::open(home.path())?;
    let now = Utc::now().timestamp();
    let (job, _) = store.create(
        spec(),
        true,
        now,
        Limits {
            max_runs: Some(1),
            ..limits(now)
        },
        None,
    )?;
    let cli = LocalCli::new(executable, home.path(), Duration::from_secs(5))?;
    let claim = async {
        let ready = home.path().join("ready");
        tokio::time::timeout(Duration::from_secs(3), async {
            while !ready.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let key = fs::read_to_string(ready)?;
        let mut args: Value = serde_json::from_slice(&fs::read(home.path().join("pending"))?)?;
        let token = args
            .as_object_mut()
            .unwrap()
            .remove("scheduleDispatchToken")
            .context("missing private token")?;
        assert_eq!(args, spec().request().1);
        Store::swarm_dispatch(home.path(), &key, token.as_str().unwrap(), &args)?;
        fs::write(home.path().join("claimed"), "")?;
        Ok::<_, anyhow::Error>(())
    };
    let (receipt, claimed) = tokio::join!(store.tick(&cli, now + 60), claim);
    claimed?;
    let receipt = receipt?.context("missing timer receipt")?;
    assert_eq!(receipt.status, "accepted");
    assert_eq!(receipt.result, Some(json!({"swarmRunId":RUN_ID})));
    assert!(store.tick(&cli, now + 61).await?.is_none());
    let run = store.runs(&job.id)?.pop().unwrap();
    assert_eq!(run.key, receipt.key);
    assert_eq!(run.swarm_run_id.as_deref(), Some(RUN_ID));
    Ok(())
}

#[test]
fn embedded_scheduler_skips_other_job_types_missed_times_and_repeat_claims() -> Result<()> {
    let home = TempDir::new()?;
    let now = Utc::now().timestamp();
    assert!(Store::due_swarm(home.path(), now, now)?.is_none());
    assert!(!home.path().join("automation").exists());
    let mut store = Store::open(home.path())?;
    let mut unrelated = spec();
    unrelated.target = Target::Agent { id: "old".into() };
    unrelated.prompt = "leave idle".into();
    let agent = store.add(unrelated, true, now - 30)?;
    let (job, _) = store.create(spec(), true, now, limits(now), None)?;
    assert!(Store::due_swarm(home.path(), now, now + 45)?.is_none());
    assert!(Store::due_swarm(home.path(), now + 61, now + 62)?.is_none());
    assert!(store.runs(&job.id)?.is_empty());
    let (mut other, started) = Store::due_swarm(home.path(), now + 61, now + 122)?.unwrap();
    assert_eq!(started.schedule.id, job.id);
    assert!(
        store
            .begin_manual(&job.id, Some("racing"), now + 122)
            .is_err()
    );
    other.finish(started, None, now + 123)?;
    assert!(Store::due_swarm(home.path(), now + 61, now + 123)?.is_none());
    assert_eq!(store.runs(&job.id)?.len(), 1);
    assert!(store.runs(&agent.id)?.is_empty());
    assert_eq!(store.get(&agent.id)?.next_at, Some(now + 30));
    Ok(())
}

#[test]
fn confirmed_delete_requires_the_current_workflow_and_an_idle_dispatcher() -> Result<()> {
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let now = Utc::now().timestamp();
    let (job, _) = store.create(spec(), true, now, limits(now), None)?;
    let mut other = spec();
    if let Target::Swarm {
        policy_revision, ..
    } = &mut other.target
    {
        *policy_revision += 1;
    }
    assert!(store.remove_workflow(&job.id, &other).is_err());
    let active = store.begin_manual(&job.id, Some("racing"), now)?.unwrap();
    assert!(store.remove_workflow(&job.id, &job.spec).is_err());
    assert!(store.get(&job.id)?.enabled);
    store.finish(active, None, now + 1)?;
    store.remove_workflow(&job.id, &job.spec)?;
    assert!(store.get(&job.id).is_err());
    Ok(())
}

#[test]
fn final_hub_claim_survives_disconnect_and_removal_without_a_timer_token() -> Result<()> {
    use pilsner_automation::{HubSwarmRequest, HubSwarmReservation};
    use uuid::Uuid;
    let home = TempDir::new()?;
    let now = Utc::now().timestamp();
    let mut store = Store::open(home.path())?;
    let (job, _) = store.create(
        spec(),
        true,
        now,
        Limits {
            max_runs: Some(1),
            ..limits(now)
        },
        None,
    )?;
    let request = HubSwarmRequest {
        origin: "https://hub.example".into(),
        worker: Uuid::new_v4(),
        run: Uuid::new_v4(),
        trigger: "review".into(),
        revision: 1,
        schedule: job.id.clone(),
        target: job.spec.target.clone(),
    };
    let HubSwarmReservation::Start(first) = store.reserve_hub_swarm(&request, now)? else {
        panic!()
    };
    assert!(first.dispatch_token().is_none());
    assert!(Store::next_swarm_report(home.path(), now + 6).is_err());
    drop(first);
    drop(store);
    let mut store = Store::open(home.path())?;
    assert!(matches!(
        store.reserve_hub_swarm(&request, now + 1)?,
        HubSwarmReservation::Reconcile
    ));
    let mut changed = request.clone();
    changed.run = Uuid::new_v4();
    assert!(store.reserve_hub_swarm(&changed, now + 1).is_err());
    assert!(
        store
            .begin_manual(&job.id, Some("another"), now + 1)
            .is_err()
    );
    assert_eq!(store.get(&job.id)?.run_count, 1);
    assert_eq!(store.runs(&job.id)?[0].status, "unknown");
    store.remove_workflow(&job.id, &job.spec)?;
    drop(store);
    Connection::open(home.path().join("automation/schedules.db"))?
        .execute_batch("DROP TABLE hub_workflow_outcomes; PRAGMA user_version=8;")?;
    assert!(Store::next_swarm_report(home.path(), now + 6)?.as_ref() == Some(&request));
    assert!(Store::next_swarm_report(home.path(), now + 6)?.is_none());
    let mut store = Store::open(home.path())?;
    store.acknowledge_swarm_report(&request, Some(RUN_ID), now + 7)?;
    assert!(Store::next_swarm_report(home.path(), now + 60)?.is_none());
    assert!(store.get(&job.id).is_err());
    drop(store);
    let path = home.path().join("automation/schedules.db");
    Connection::open(&path)?.execute_batch(
        "ALTER TABLE hub_workflow_outcomes DROP COLUMN notices_ack; PRAGMA user_version=9;",
    )?;
    let candidates =
        |origin, worker, at| Store::hub_workflow_outcomes(home.path(), origin, worker, "", at);
    assert!(candidates("https://other.example", request.worker, now + 8)?.is_empty());
    assert!(candidates(&request.origin, Uuid::new_v4(), now + 8)?.is_empty());
    let rows = candidates(&request.origin, request.worker, now + 8)?;
    assert_eq!(rows.len(), 1);
    let tracked = &rows[0];
    assert_eq!(
        (tracked.run, tracked.local_run.as_str()),
        (request.run, RUN_ID)
    );
    assert_eq!(tracked.notices_ack, 0);
    assert_eq!(
        Connection::open(&path)?
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        9
    );
    assert!(candidates(&request.origin, request.worker, now + 7 + 86400)?.is_empty());
    let mut store = Store::open(home.path())?;
    store.acknowledge_hub_notice(&tracked.invocation, 2)?;
    let upgraded = candidates(&request.origin, request.worker, now + 8)?;
    assert_eq!(upgraded.len(), 1);
    assert_eq!(upgraded[0].notices_ack, 2);
    store.finish_hub_workflow(&tracked.invocation)?;
    store.acknowledge_swarm_report(&request, Some(RUN_ID), now + 9)?;
    assert!(candidates(&request.origin, request.worker, now + 10)?.is_empty());
    Ok(())
}

#[test]
fn v7_timer_runs_on_upgrade_without_opening_the_schedule_screen() -> Result<()> {
    let home = TempDir::new()?;
    let now = Utc::now().timestamp();
    let mut store = Store::open(home.path())?;
    let (job, _) = store.create(spec(), true, now, limits(now), None)?;
    drop(store);
    let path = home.path().join("automation/schedules.db");
    Connection::open(&path)?.execute_batch(
        "DROP TABLE hub_workflow_outcomes; DROP TABLE hub_swarm_reports; PRAGMA user_version=7",
    )?;
    assert!(Store::due_swarm(home.path(), now, now + 55)?.is_none());
    assert!(!home.path().join("automation/backups").exists());
    let (mut store, run) =
        Store::due_swarm(home.path(), now, now + 60)?.context("old timer was silently skipped")?;
    assert_eq!(run.schedule.id, job.id);
    store.finish(run, None, now + 61)?;
    assert_eq!(store.runs(&job.id)?.len(), 1);
    let backups = fs::read_dir(home.path().join("automation/backups"))?
        .collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(backups.len(), 1);
    assert!(
        backups[0]
            .file_name()
            .to_string_lossy()
            .starts_with("before-v7-to-v10-")
    );
    assert_eq!(
        Connection::open(&path)?
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        10
    );
    Ok(())
}

#[test]
fn migration_from_six_keeps_the_old_ledger_backup() -> Result<()> {
    let home = TempDir::new()?;
    let now = Utc::now().timestamp();
    let mut store = Store::open(home.path())?;
    let mut old_spec = spec();
    old_spec.target = Target::Agent {
        id: "old-agent".into(),
    };
    old_spec.prompt = "old prompt".into();
    let old = store.add(old_spec, true, now)?;
    let invocation = store.begin_manual(&old.id, None, now)?.unwrap();
    let key = invocation.key.clone();
    store.finish(invocation, Some(&json!({"accepted":true})), now)?;
    drop(store);

    let db = Connection::open(home.path().join("automation/schedules.db"))?;
    db.execute_batch(
        "DROP TABLE hub_workflow_outcomes; DROP TABLE hub_swarm_reports;
         ALTER TABLE schedule_runs DROP COLUMN swarm_run_id;
         ALTER TABLE schedule_runs DROP COLUMN swarm_dispatch_token_hash;
         PRAGMA user_version=6;",
    )?;
    assert_eq!(Store::active_heartbeats(home.path(), now)?[0].id, old.id);
    assert!(!home.path().join("automation/backups").exists());
    let store = Store::open(home.path())?;
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        10
    );
    let runs = store.runs(&old.id)?;
    assert_eq!(runs[0].key, key);
    assert_eq!(runs[0].swarm_run_id, None);
    let backups = fs::read_dir(home.path().join("automation/backups"))?
        .collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(backups.len(), 1);
    assert!(
        backups[0]
            .file_name()
            .to_string_lossy()
            .starts_with("before-v6-to-v10-")
    );
    let backup = Connection::open_with_flags(backups[0].path(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert_eq!(
        backup.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        6
    );
    assert_eq!(
        backup.query_row(
            "SELECT status FROM schedule_runs WHERE invocation=?1",
            [&key],
            |r| r.get::<_, String>(0)
        )?,
        "accepted"
    );
    Ok(())
}
