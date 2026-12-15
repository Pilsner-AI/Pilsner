use pilsner_automation::{NewAgentEdit, Spec, Store, Target, Trigger};
use serde_json::json;
use tempfile::TempDir;

const OWNER: &str = "agt_owner";
const PROMPT: &str = "Report progress";

fn cron(expression: &str) -> Trigger {
    Trigger::Cron {
        expression: expression.into(),
    }
}

fn zoned(expression: &str, timezone: &str) -> Trigger {
    Trigger::ZonedCron {
        expression: expression.into(),
        timezone: timezone.into(),
    }
}

fn spec(trigger: Trigger) -> Spec {
    Spec {
        name: "Check status".into(),
        prompt: PROMPT.into(),
        target: Target::Agent { id: OWNER.into() },
        trigger,
    }
}

#[test]
fn cadence_edit_keeps_timezone_history_and_limits_and_replays_after_restart() -> anyhow::Result<()>
{
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let created = store.create_heartbeat(
        spec(zoned("* * * * *", "America/New_York")),
        100,
        Some(4),
        Some(1000),
        "create",
    )?;
    let id = &created.id;
    let run = store.begin_manual(id, Some("manual"), 101)?.unwrap();
    let run_key = run.key.clone();
    store.finish(run, Some(&json!({"accepted":true})), 102)?;

    let changed =
        store.edit_heartbeat_cadence(id, OWNER, cron("*/5 * * * *"), 103, "edit", PROMPT)?;
    assert_eq!(changed.spec, spec(zoned("*/5 * * * *", "America/New_York")));
    assert_eq!((changed.enabled, changed.next_at), (true, Some(300)));
    assert_eq!(
        (changed.max_runs, changed.expires_at),
        (Some(4), Some(1100))
    );
    assert_eq!((changed.created_at, changed.updated_at), (100, 103));
    assert_eq!(changed.run_count, 1);
    assert_eq!(changed.last_run.as_deref(), Some(run_key.as_str()));
    assert_eq!(changed.last_status.as_deref(), Some("accepted"));
    assert_eq!(changed.last_attempt_at, Some(101));
    drop(store);

    let mut store = Store::open(home.path())?;
    let replay =
        store.edit_heartbeat_cadence(id, OWNER, cron("*/5 * * * *"), 104, "edit", PROMPT)?;
    assert_eq!(replay.spec, changed.spec);
    assert_eq!((replay.next_at, replay.updated_at), (Some(300), 103));
    let error = store
        .edit_heartbeat_cadence(
            id,
            OWNER,
            zoned("*/5 * * * *", "America/New_York"),
            104,
            "edit",
            PROMPT,
        )
        .unwrap_err();
    assert!(error.to_string().contains("different input"));

    // An unchanged effective cadence must not advance a pending occurrence.
    let same = store.edit_heartbeat_cadence(id, OWNER, cron("*/5 * * * *"), 301, "same", PROMPT)?;
    assert_eq!(same.next_at, Some(300));
    let later = store.edit_heartbeat_cadence(
        id,
        OWNER,
        zoned("*/10 * * * *", "UTC"),
        302,
        "later",
        PROMPT,
    )?;
    let replay =
        store.edit_heartbeat_cadence(id, OWNER, cron("*/5 * * * *"), 303, "edit", PROMPT)?;
    assert_eq!(replay.spec, later.spec);
    let runs = store.runs(id)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].key, run_key);
    assert_eq!(runs[0].status, "accepted");
    Ok(())
}

#[test]
fn cadence_edit_checks_owner_trigger_and_dispatch_lock_without_consuming_failed_keys()
-> anyhow::Result<()> {
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let interval = Trigger::Heartbeat { seconds: 10 };
    let job = store.add(spec(interval.clone()), true, 100)?;
    let id = &job.id;
    let mut workspace = spec(cron("* * * * *"));
    workspace.target = Target::Workspace {
        id: "wks_fixture".into(),
        provider: "fixture".into(),
        model: None,
    };
    let workspace = store.add(workspace, false, 100)?;
    let replacement = cron("*/5 * * * *");
    for (id, caller) in [(id.as_str(), "agt_other"), (workspace.id.as_str(), OWNER)] {
        let error = store
            .edit_heartbeat_cadence(id, caller, replacement.clone(), 101, "change", PROMPT)
            .unwrap_err();
        assert_eq!(error.to_string(), "unknown heartbeat ID");
    }

    for invalid in [interval, cron("bad cron"), zoned("* * * * *", "invalid")] {
        assert!(
            store
                .edit_heartbeat_cadence(id, OWNER, invalid, 101, "change", PROMPT)
                .is_err()
        );
    }
    assert!(
        store
            .edit_heartbeat_cadence(id, OWNER, replacement.clone(), 101, "", PROMPT)
            .is_err()
    );
    assert_eq!(store.get(id)?.spec, job.spec);

    let running = store.begin_manual(id, Some("dispatch"), 102)?.unwrap();
    let mut other = Store::open(home.path())?;
    let error = other
        .edit_heartbeat_cadence(id, OWNER, cron("*/2 * * * *"), 103, "change", PROMPT)
        .unwrap_err();
    assert!(error.to_string().contains("dispatch.lock"));
    store.finish(running, Some(&json!({"accepted":true})), 104)?;

    let edited = other.edit_heartbeat_cadence(id, OWNER, replacement, 105, "change", PROMPT)?;
    assert_eq!(edited.spec.trigger, cron("*/5 * * * *"));
    let mut updated = workspace.spec.clone();
    updated.prompt = "new prompt".into();
    let error = other
        .edit_new_agent(
            &workspace.id,
            NewAgentEdit {
                original: workspace.spec.clone(),
                spec: updated,
                max_runs: None,
                expires_after: None,
                request: json!({"prompt":"new prompt"}),
            },
            106,
            "change",
        )
        .unwrap_err();
    assert!(error.to_string().contains("different input"));
    assert_eq!(other.get(&workspace.id)?.spec, workspace.spec);
    Ok(())
}

#[test]
fn cadence_edit_leaves_paused_and_completed_heartbeats_inactive() -> anyhow::Result<()> {
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let paused = store.add(spec(cron("* * * * *")), false, 100)?;
    let changed = store.edit_heartbeat_cadence(
        &paused.id,
        OWNER,
        cron("*/5 * * * *"),
        110,
        "paused",
        PROMPT,
    )?;
    assert_eq!(changed.spec.trigger, cron("*/5 * * * *"));
    assert_eq!(
        (changed.enabled, changed.next_at, changed.paused_at),
        (false, None, Some(100))
    );
    assert!(store.runs(&paused.id)?.is_empty());
    assert_eq!(store.enable(&paused.id, true, 111)?.next_at, Some(300));

    let mut completed_spec = spec(cron("* * * * *"));
    completed_spec.name = "Limited".into();
    let limited = store.create_heartbeat(completed_spec, 100, Some(1), None, "limited")?;
    let run = store
        .begin_manual(&limited.id, Some("final"), 101)?
        .unwrap();
    store.finish(run, Some(&json!({"accepted":true})), 102)?;
    let completed = store.edit_heartbeat_cadence(
        &limited.id,
        OWNER,
        cron("*/10 * * * *"),
        103,
        "done",
        PROMPT,
    )?;
    assert!(completed.completed(103));
    assert_eq!(
        (completed.enabled, completed.next_at, completed.run_count),
        (false, None, 1)
    );
    assert_eq!(completed.spec.trigger, cron("*/10 * * * *"));
    assert_eq!(store.runs(&limited.id)?.len(), 1);
    assert!(store.enable(&limited.id, true, 104).is_err());

    let mut expires_spec = spec(cron("* * * * *"));
    expires_spec.name = "Expires".into();
    let expires = store.create_heartbeat(expires_spec, 100, None, Some(5), "expires")?;
    assert!(expires.enabled);
    let expired = store.edit_heartbeat_cadence(
        &expires.id,
        OWNER,
        cron("*/10 * * * *"),
        105,
        "expired",
        PROMPT,
    )?;
    assert!(expired.completed(105));
    assert_eq!(
        (expired.enabled, expired.next_at, expired.expires_at),
        (false, None, Some(105))
    );
    assert!(store.runs(&expires.id)?.is_empty());
    Ok(())
}

#[test]
fn cadence_edit_requires_the_prompt_that_was_authorized() -> anyhow::Result<()> {
    let home = TempDir::new()?;
    let mut store = Store::open(home.path())?;
    let created = store.create_heartbeat(spec(cron("* * * * *")), 100, None, None, "create")?;
    let mut refreshed = created.spec.clone();
    refreshed.prompt = "A new prompt".into();
    let changed = store.create_heartbeat(refreshed.clone(), 101, None, None, "refresh")?;
    assert_eq!(changed.id, created.id);
    let edit = cron("*/10 * * * *");
    let error = store
        .edit_heartbeat_cadence(&created.id, OWNER, edit.clone(), 102, "edit", PROMPT)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("prompt changed during authorization")
    );
    assert_eq!(store.get(&created.id)?.spec, refreshed);

    let edited = store.edit_heartbeat_cadence(
        &created.id,
        OWNER,
        edit.clone(),
        103,
        "edit",
        &refreshed.prompt,
    )?;
    assert_eq!(edited.spec.prompt, refreshed.prompt);
    let mut later = edited.spec;
    later.prompt = "An even newer prompt".into();
    store.create_heartbeat(later.clone(), 104, None, None, "refresh-again")?;
    let error = store
        .edit_heartbeat_cadence(&created.id, OWNER, edit, 105, "edit", &later.prompt)
        .unwrap_err();
    assert!(error.to_string().contains("different input"));
    Ok(())
}
