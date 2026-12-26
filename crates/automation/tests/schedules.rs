#![cfg(unix)]

use chrono::{TimeZone, Utc};
use pilsner_automation::{Spec, Store, Target, Trigger, local_cli::LocalCli};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command, time::Duration};
use tempfile::TempDir;

fn cli_fixture(root: &TempDir) -> PathBuf {
    let path = root.path().join("fake-pilsner");
    fs::write(
        &path,
        r#"#!/bin/sh
set -eu
test "$1" = --home
test "$3" = --json
test "$4" = --key
test "$6" = rpc
test "$#" -eq 8
test "$8" = -
test -z "${PILSNER_HOST-}"
test -z "${PILSNER_PASSWORD-}"
payload=$(cat)
printf '%s\t%s\t%s\n' "$5" "$7" "$payload" >> "$2/calls"
if test -f "$2/crash"; then exit 1; fi
if test -f "$2/result"; then cat "$2/result"; else printf '{"accepted":true}\n'; fi
"#,
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn spec(name: &str, interval: u32) -> Spec {
    Spec {
        name: name.into(),
        target: Target::Agent {
            id: "agt_fixture".into(),
        },
        prompt: "-literal; printf danger".into(),
        trigger: Trigger::Heartbeat { seconds: interval },
    }
}

#[test]
fn deadlines_and_manual_receipts_survive_restarts() {
    use pilsner_automation::Limits;
    let root = TempDir::new().unwrap();
    let mut store = Store::open(root.path()).unwrap();
    let limits = Limits {
        max_runs: Some(2),
        expires_at: Some(150),
    };
    let (first, new) = store
        .create(spec("counted", 10), true, 100, limits, Some("create"))
        .unwrap();
    assert!(new);
    let id = &first.id;
    let (retry, new) = store
        .create(spec("counted", 10), true, 101, limits, Some("create"))
        .unwrap();
    assert!(!new);
    assert_eq!(&retry.id, id);
    assert!(
        store
            .create(spec("different", 10), true, 101, limits, Some("create"))
            .is_err()
    );
    let operation = store.begin_manual(id, Some("lost"), 102).unwrap().unwrap();
    let key = operation.key.clone();
    drop(operation);
    drop(store);
    let mut store = Store::open(root.path()).unwrap();
    assert!(store.begin_manual(id, Some("lost"), 103).unwrap().is_none());
    let records = store.runs(id).unwrap();
    assert_eq!(records[0].key, key);
    assert_eq!(records[0].status, "unknown");
    let final_run = store.begin_manual(id, Some("last"), 104).unwrap().unwrap();
    store
        .finish(final_run, Some(&serde_json::json!({"accepted":true})), 105)
        .unwrap();
    let done = store.get(id).unwrap();
    assert!(done.completed(105) && !done.enabled && done.next_at.is_none());
    assert!(store.begin_manual(id, Some("extra"), 106).is_err());
    assert!(store.enable(id, true, 106).is_err());
    assert_eq!(store.runs(id).unwrap().len(), 2);
    let (expires, _) = store
        .create(spec("expires", 10), false, 100, limits, None)
        .unwrap();
    assert!(!expires.completed(149));
    assert!(store.begin_manual(&expires.id, None, 150).is_err());
    assert!(store.enable(&expires.id, true, 150).is_err());
    assert!(store.runs(&expires.id).unwrap().is_empty());
}

#[test]
fn relative_creation_retry_keeps_the_original_deadline_after_restart() {
    let root = TempDir::new().unwrap();
    let (first, new) = Store::open(root.path())
        .unwrap()
        .create_with_relative_expiry(spec("relative", 10), true, 100, Some(2), 50, Some("create"))
        .unwrap();
    assert!(new);
    assert_eq!(first.expires_at, Some(150));

    let mut store = Store::open(root.path()).unwrap();
    let (retry, new) = store
        .create_with_relative_expiry(spec("relative", 10), true, 160, Some(2), 50, Some("create"))
        .unwrap();
    assert!(!new);
    assert_eq!(retry.id, first.id);
    assert_eq!(retry.expires_at, first.expires_at);
    assert_eq!(retry.next_at, first.next_at);
    assert!(retry.completed(160));
    let mismatch = store
        .create_with_relative_expiry(spec("relative", 10), true, 160, Some(2), 51, Some("create"))
        .unwrap_err();
    assert!(mismatch.to_string().contains("different input"));
    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn new_agent_edits_preserve_deadlines_and_are_atomic_with_dispatch() -> anyhow::Result<()> {
    use pilsner_automation::NewAgentEdit;
    use serde_json::json;

    let root = TempDir::new()?;
    let mut store = Store::open(root.path())?;
    let mut input = spec("fixture", 100);
    input.target = Target::Workspace {
        id: "wsp_fixture".into(),
        provider: "codex".into(),
        model: None,
    };
    let job = store.add(input.clone(), true, 100)?;
    let id = &job.id;
    let edit = |original: &Spec, expires_after| {
        let mut spec = original.clone();
        spec.prompt = "new agent fixture".into();
        NewAgentEdit {
            original: original.clone(),
            spec,
            max_runs: Some(Some(3)),
            expires_after: Some(Some(expires_after)),
            request: json!({"prompt":"new agent fixture","maxRuns":3,"expiresIn":expires_after}),
        }
    };
    assert!(store.remove(id).is_err());

    let mut competing = Store::open(root.path())?;
    let call = store.begin_manual(id, None, 101)?.unwrap();
    let edit_denied = competing
        .edit_new_agent(id, edit(&input, 50), 102, "edit")
        .unwrap_err();
    assert!(edit_denied.to_string().contains("dispatch.lock"));
    let remove_denied = competing.remove_new_agent(id, &input).unwrap_err();
    assert!(remove_denied.to_string().contains("dispatch.lock"));
    store.finish(call, Some(&json!({})), 103)?;

    let first = competing.edit_new_agent(id, edit(&input, 50), 104, "edit")?;
    assert!(first.enabled);
    assert_eq!(first.next_at, job.next_at);
    assert_eq!(first.expires_at, Some(154));
    assert_eq!(competing.runs(id)?.len(), 1);
    drop(competing);
    let mut restarted = Store::open(root.path())?;
    let replay = restarted.edit_new_agent(id, edit(&first.spec, 50), 130, "edit")?;
    assert_eq!(replay.expires_at, first.expires_at);
    assert_eq!(replay.updated_at, first.updated_at);

    let different_input = restarted
        .edit_new_agent(id, edit(&first.spec, 60), 131, "edit")
        .unwrap_err();
    assert!(different_input.to_string().contains("different input"));
    assert!(
        restarted
            .edit_new_agent(id, edit(&input, 60), 131, "other")
            .is_err()
    );
    assert!(restarted.remove_new_agent(id, &input).is_err());
    assert!(restarted.get(id)?.enabled);
    assert_eq!(restarted.get(id)?.spec, first.spec);

    restarted.remove_new_agent(id, &first.spec)?;
    assert!(restarted.get(id).is_err());
    let heartbeat = restarted.add(spec("fixture heartbeat", 100), true, 100)?;
    assert!(
        restarted
            .remove_new_agent(&heartbeat.id, &heartbeat.spec)
            .is_err()
    );
    assert!(restarted.get(&heartbeat.id)?.enabled);
    Ok(())
}

#[test]
fn heartbeat_delete_serializes_with_dispatch_and_scopes_by_caller() {
    let root = TempDir::new().unwrap();
    let mut store = Store::open(root.path()).unwrap();
    let mut heartbeat = spec("specific heartbeat", 10);
    heartbeat.trigger = Trigger::Cron {
        expression: "*/5 * * * *".into(),
    };
    let job = store
        .create_heartbeat(heartbeat.clone(), 100, Some(1), Some(50), "create")
        .unwrap();
    assert!(store.remove_heartbeat(&job.id, "different-agent").is_err());
    assert!(store.get(&job.id).unwrap().enabled);

    let run = store.begin_manual(&job.id, None, 101).unwrap().unwrap();
    let mut competing = Store::open(root.path()).unwrap();
    assert!(
        competing
            .remove_heartbeat(&job.id, "agt_fixture")
            .unwrap_err()
            .to_string()
            .contains("dispatch.lock")
    );
    store
        .finish(run, Some(&serde_json::json!({})), 102)
        .unwrap();

    let replacement = store
        .create_heartbeat(heartbeat.clone(), 103, Some(1), Some(50), "create-again")
        .unwrap();
    assert_ne!(job.id, replacement.id);
    assert!(replacement.enabled);
    assert_eq!(replacement.expires_at, Some(153));
    assert!(store.remove(&replacement.id).is_err());
    store
        .remove_heartbeat(&replacement.id, "agt_fixture")
        .unwrap();
    assert!(store.get(&replacement.id).is_err());
    assert!(
        store
            .create_heartbeat(heartbeat, 105, Some(1), Some(50), "create-again")
            .is_err()
    );
    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn upgrade_preserves_paused_jobs_without_reissuing_old_attempts() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("automation");
    fs::create_dir(&dir).unwrap();
    let db = Connection::open(dir.join("schedules.db")).unwrap();
    db.execute_batch("CREATE TABLE schedules(id TEXT PRIMARY KEY, spec TEXT NOT NULL, enabled INTEGER NOT NULL,next_at INTEGER,last_run TEXT,last_status TEXT,last_attempt_at INTEGER);
        CREATE TABLE imported_schedules(host_id TEXT, source_id TEXT, review_key TEXT,schedule_id TEXT);
        PRAGMA user_version=2;").unwrap();
    db.execute(
        "INSERT INTO schedules VALUES('old',?1,0,NULL,'previous','started',70)",
        [serde_json::to_string(&spec("legacy", 120)).unwrap()],
    )
    .unwrap();
    drop(db);
    for _ in 0..2 {
        let mut store = Store::open(root.path()).unwrap();
        let _lock = store.start_service(80).unwrap();
        let job = store.get("old").unwrap();
        assert!(!job.enabled && job.next_at.is_none());
        assert_eq!(job.last_status.as_deref(), Some("unknown"));
        let history = store.runs("old").unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].key, "previous");
        assert_eq!(history[0].status, "unknown");
    }
}

#[test]
fn cron_understands_calendar_fields_and_rejects_bad_inputs() {
    let starting = Utc.with_ymd_and_hms(2026, 12, 14, 10, 7, 5).unwrap();
    let friday = Utc.with_ymd_and_hms(2026, 12, 18, 9, 30, 0).unwrap();
    let expression = Trigger::Cron {
        expression: "30 9 * DEC FRI".into(),
    };
    assert_eq!(
        expression.next(starting.timestamp()).unwrap(),
        friday.timestamp()
    );
    assert!(
        Trigger::Cron {
            expression: "* * * *".into()
        }
        .next(starting.timestamp())
        .is_err()
    );
    assert!(
        Trigger::Cron {
            expression: "99 * * * *".into()
        }
        .next(starting.timestamp())
        .is_err()
    );
    assert!(
        Trigger::Heartbeat { seconds: 0 }
            .next(starting.timestamp())
            .is_err()
    );
}

#[tokio::test]
async fn records_attempt_before_dispatch_and_does_not_replay_on_restart() {
    let root = TempDir::new().unwrap();
    let cli = LocalCli::new(cli_fixture(&root), root.path(), Duration::from_secs(3)).unwrap();
    let mut store = Store::open(root.path()).unwrap();
    let job = store.add(spec("fixture", 10), true, 100).unwrap();
    let id = &job.id;
    assert_eq!(job.next_at, Some(110));
    let lock = store.start_service(100).unwrap();
    assert!(
        Store::open(root.path())
            .unwrap()
            .start_service(100)
            .is_err()
    );
    assert!(store.tick(&cli, 109).await.unwrap().is_none());
    let receipt = store.tick(&cli, 110).await.unwrap().unwrap();
    assert_eq!(receipt.result.unwrap()["accepted"], true);
    assert_eq!(store.get(id).unwrap().next_at, Some(120));
    assert!(store.tick(&cli, 110).await.unwrap().is_none());
    store.enable(id, false, 112).unwrap();
    assert!(store.tick(&cli, 120).await.unwrap().is_none());
    let once = store.run_once(&cli, id, 121).await.unwrap();
    assert_ne!(receipt.key, once.key);
    assert_eq!(store.get(id).unwrap().next_at, None);
    store.enable(id, true, 124).unwrap();
    assert_eq!(store.get(id).unwrap().next_at, Some(134));
    drop(store);
    drop(lock);

    // Simulate a process killed after a durable attempt but before its receipt.
    let db = Connection::open(root.path().join("automation/schedules.db")).unwrap();
    db.execute(
        "UPDATE schedules SET last_run='old-unknown',last_status='started' WHERE id=?1",
        [id],
    )
    .unwrap();
    drop(db);
    let mut restarted = Store::open(root.path()).unwrap();
    let _lease = restarted.start_service(140).unwrap();
    let job = restarted.get(id).unwrap();
    assert_eq!(job.last_status.as_deref(), Some("unknown"));
    assert_eq!(job.last_run.as_deref(), Some("old-unknown"));
    assert_eq!(job.next_at, Some(150));
    assert!(restarted.tick(&cli, 140).await.unwrap().is_none());
    assert_eq!(
        fs::read_to_string(root.path().join("calls"))
            .unwrap()
            .lines()
            .count(),
        2
    );

    fs::write(root.path().join("crash"), "").unwrap();
    assert!(
        restarted
            .tick(&cli, 150)
            .await
            .unwrap_err()
            .to_string()
            .contains("was not retried")
    );
    assert_eq!(
        restarted.get(id).unwrap().last_status.as_deref(),
        Some("unknown")
    );
    assert!(restarted.tick(&cli, 150).await.unwrap().is_none());
    let output = fs::read_to_string(root.path().join("calls")).unwrap();
    let rows: Vec<_> = output.lines().collect();
    assert_eq!(rows.len(), 3);
    assert!(rows[0].starts_with(&format!("{}\tagent.send\t", receipt.key)));
    assert!(rows[1].starts_with(&format!("{}\tagent.send\t", once.key)));
    let mut request: Value = serde_json::from_str(rows[0].splitn(3, '\t').nth(2).unwrap()).unwrap();
    let token = request
        .as_object_mut()
        .unwrap()
        .remove("scheduleDispatchToken")
        .unwrap();
    assert!(token.as_str().is_some_and(|value| value.len() == 32));
    assert_eq!(
        request,
        json!({"id":"agt_fixture","prompt":"-literal; printf danger"})
    );
}

#[test]
fn binary_routes_run_once_to_the_selected_home_and_workspace() {
    let root = TempDir::new().unwrap();
    let cli = cli_fixture(&root);
    let run = |args: &[&str]| -> Value {
        let result = Command::new(env!("CARGO_BIN_EXE_pilsner-automation"))
            .env("PILSNER_HOST", "must-not-use")
            .env("PILSNER_PASSWORD", "must-not-use")
            .arg("--home")
            .arg(root.path())
            .arg("--cli")
            .arg(&cli)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice(&result.stdout).unwrap()
    };
    let schedule = run(&[
        "cron",
        "--workspace",
        "wks_fixture",
        "--provider",
        "fixture",
        "--name",
        "test",
        "--prompt",
        "a prompt",
        "--expression",
        "0 12 * * MON",
        "--paused",
    ]);
    assert_eq!(schedule["enabled"], false);
    let id = schedule["id"].as_str().unwrap();
    let acceptance = run(&["run-once", id]);
    assert_eq!(acceptance["status"], "accepted");
    let line = fs::read_to_string(root.path().join("calls")).unwrap();
    let mut parts = line.trim_end().split('\t');
    assert_eq!(parts.next(), acceptance["key"].as_str());
    assert_eq!(parts.next(), Some("agent.create"));
    let payload: Value = serde_json::from_str(parts.next().unwrap()).unwrap();
    assert_eq!(payload["provider"], "fixture");
    assert_eq!(payload["workspaceId"], "wks_fixture");
    assert_eq!(payload["prompt"], "a prompt");
    assert!(payload.get("scheduleRun").is_none());
    assert!(payload.get("thinkingOptionId").is_none());
    assert_eq!(run(&["inspect", id])["enabled"], false);
}

#[test]
fn binary_checks_workspace_options_and_explicit_archive_choice_for_worktrees() {
    let root = TempDir::new().unwrap();
    let cli = cli_fixture(&root);
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_pilsner-automation"))
            .arg("--home")
            .arg(root.path())
            .arg("--cli")
            .arg(&cli)
            .args(args)
            .output()
            .unwrap()
    };
    let create = |args: &[&str]| {
        let all = [
            &[
                "heartbeat",
                "--seconds",
                "30",
                "--name",
                "test",
                "--prompt",
                "fixture",
                "--paused",
            ],
            args,
        ]
        .concat();
        run(&all)
    };
    assert!(
        !create(&["--workspace", "wks_fixture", "--worktree"])
            .status
            .success()
    );
    assert!(
        !create(&["--agent", "agt_fixture", "--archive-on-finish", "true"])
            .status
            .success()
    );
    assert!(
        !create(&["--agent", "agt_fixture", "--thinking-option-id", "high"])
            .status
            .success()
    );
    let added = create(&[
        "--workspace",
        "wks_fixture",
        "--worktree",
        "--archive-on-finish",
        "false",
        "--thinking-option-id",
        "high",
    ]);
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let schedule: Value = serde_json::from_slice(&added.stdout).unwrap();
    assert_eq!(schedule["spec"]["target"]["thinking_option_id"], "high");
    assert_eq!(schedule["spec"]["target"]["worktree"], true);
    assert_eq!(schedule["spec"]["target"]["archive_on_finish"], false);
    assert_eq!(schedule["enabled"], false);
    let id = schedule["id"].as_str().unwrap();
    let result = run(&["run-once", id]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let line = fs::read_to_string(root.path().join("calls")).unwrap();
    let payload: Value = serde_json::from_str(line.trim_end().split('\t').nth(2).unwrap()).unwrap();
    assert_eq!(payload["thinkingOptionId"], "high");
    assert_eq!(
        payload["scheduleRun"],
        json!({"archiveOnFinish":false,"isolation":"worktree"})
    );
}

#[test]
fn legacy_workspace_agent_spec_keeps_its_receipt_input_and_dispatch_shape() {
    let saved = r#"{"name":"Fixture","target":{"kind":"workspace_agent","id":"wks_source","provider":"fixture","model":"fixture-model","mode_id":"fixture-mode","title":"Fixture title"},"prompt":"fixture prompt","trigger":{"kind":"heartbeat","seconds":10}}"#;
    let spec: Spec = serde_json::from_str(saved).unwrap();
    assert_eq!(serde_json::to_string(&spec).unwrap(), saved);
    assert_eq!(
        spec.request(),
        (
            "agent.create",
            json!({
                "workspaceId":"wks_source","provider":"fixture","model":"fixture-model",
                "modeId":"fixture-mode","title":"Fixture title","prompt":"fixture prompt",
                "background":true,
            })
        )
    );
}

#[test]
fn workspace_thinking_option_validates_text_and_is_part_of_creation_receipt() -> anyhow::Result<()>
{
    let root = TempDir::new()?;
    let mut store = Store::open(root.path())?;
    let spec_with = |option| Spec {
        target: Target::WorkspaceAgent {
            id: "wks_source".into(),
            provider: "fixture".into(),
            model: None,
            mode_id: None,
            title: None,
            archive_on_finish: None,
            worktree: false,
            thinking_option_id: Some(option),
        },
        ..spec("thinking", 10)
    };
    let create = |store: &mut Store, value| {
        store.create(
            spec_with(value),
            false,
            100,
            Default::default(),
            Some("thinking"),
        )
    };
    for invalid in [
        "".into(),
        " high ".into(),
        "hi\tgh".into(),
        "\u{e9}".repeat(257),
    ] {
        assert!(
            create(&mut store, invalid).is_err(),
            "invalid thinking option was accepted"
        );
    }
    assert!(store.list()?.is_empty());
    let limit = "\u{e9}".repeat(256);
    let (created, new) = create(&mut store, limit.clone())?;
    assert!(new);
    assert_eq!(store.get(&created.id)?.spec, spec_with(limit.clone()));
    assert_eq!(created.spec.request().1["thinkingOptionId"], limit);
    let (replayed, new) = create(&mut store, limit)?;
    assert!(!new);
    assert_eq!(replayed.id, created.id);
    assert!(create(&mut store, "high".into()).is_err());
    Ok(())
}

#[test]
fn worktree_schedules_require_explicit_retention_and_bind_it_to_the_creation_key()
-> anyhow::Result<()> {
    let root = TempDir::new()?;
    let mut store = Store::open(root.path())?;
    let mut spec: Spec = serde_json::from_value(json!({
        "name": "Fixture",
        "target": {
            "kind": "workspace_agent", "id": "wks_source", "provider": "fixture",
            "worktree": true
        },
        "prompt": "fixture prompt",
        "trigger": {"kind": "heartbeat", "seconds": 10}
    }))?;
    let create = |store: &mut Store, spec: &Spec| {
        store.create(
            spec.clone(),
            false,
            100,
            Default::default(),
            Some("worktree"),
        )
    };
    assert!(create(&mut store, &spec).is_err());
    assert!(store.list()?.is_empty());
    let Target::WorkspaceAgent {
        archive_on_finish, ..
    } = &mut spec.target
    else {
        unreachable!()
    };
    *archive_on_finish = Some(false);
    let (created, new) = create(&mut store, &spec)?;
    assert!(new);
    let (replayed, new) = create(&mut store, &spec)?;
    assert!(!new);
    assert_eq!(created.id, replayed.id);
    assert_eq!(
        created.spec.request().1["scheduleRun"],
        json!({
            "archiveOnFinish": false, "isolation": "worktree"
        })
    );
    let Target::WorkspaceAgent { worktree, .. } = &mut spec.target else {
        unreachable!()
    };
    *worktree = false;
    assert!(create(&mut store, &spec).is_err());
    Ok(())
}

#[tokio::test]
async fn isolated_run_receipts_use_the_workspace_returned_by_the_daemon() -> anyhow::Result<()> {
    let root = TempDir::new()?;
    let cli = LocalCli::new(cli_fixture(&root), root.path(), Duration::from_secs(10))?;
    let mut store = Store::open(root.path())?;

    for (archive, worktree) in [(false, false), (true, true)] {
        let spec = Spec {
            target: Target::WorkspaceAgent {
                id: "wks_source".into(),
                provider: "fixture".into(),
                model: Some("fixture-model".into()),
                mode_id: Some("fixture-mode".into()),
                title: Some("Fixture title".into()),
                archive_on_finish: Some(archive),
                worktree,
                thinking_option_id: None,
            },
            ..spec("Fixture", 10)
        };
        let (schedule, new) = store.create(
            spec.clone(),
            archive,
            100,
            Default::default(),
            Some(if archive {
                "create-timed"
            } else {
                "create-manual"
            }),
        )?;
        assert!(new);
        assert_eq!(store.get(&schedule.id)?.spec, spec);
        fs::write(
            root.path().join("result"),
            json!({
                "id":if archive { "agt_timed" } else { "agt_manual" },
                "workspaceId":if archive { "wks_timed" } else { "wks_manual" },
            })
            .to_string(),
        )?;
        let receipt = if archive {
            let receipt = store.tick(&cli, 110).await?.unwrap();
            assert!(store.tick(&cli, 110).await?.is_none());
            receipt
        } else {
            store.run_once(&cli, &schedule.id, 101).await?
        };

        let calls = fs::read_to_string(root.path().join("calls"))?;
        assert_eq!(calls.lines().count(), if archive { 2 } else { 1 });
        let parts: Vec<_> = calls.lines().last().unwrap().split('\t').collect();
        assert_eq!(parts[0], receipt.key);
        assert_eq!(parts[1], "agent.create");
        let schedule_run = if worktree {
            json!({"archiveOnFinish":archive,"isolation":"worktree"})
        } else {
            json!({"archiveOnFinish":archive})
        };
        assert_eq!(
            serde_json::from_str::<Value>(parts[2])?,
            json!({
                "workspaceId":"wks_source","provider":"fixture","model":"fixture-model",
                "modeId":"fixture-mode","title":"Fixture title","prompt":spec.prompt,
                "background":true,"scheduleRun":schedule_run,
            })
        );
        let logs = store.runs(&schedule.id)?;
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].key, receipt.key);
        assert_eq!(logs[0].status, "accepted");
        assert_eq!(
            logs[0].agent_id.as_deref(),
            Some(if archive { "agt_timed" } else { "agt_manual" })
        );
        assert_eq!(
            logs[0].workspace_id.as_deref(),
            Some(if archive { "wks_timed" } else { "wks_manual" })
        );
    }
    Ok(())
}
