#![cfg(unix)]

use chrono::{TimeZone, Utc};
use pilsner_automation::{Spec, Store, Target, Trigger, local_cli::LocalCli};
use rusqlite::Connection;
use serde_json::Value;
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
test -z "${PILSNER_HOST-}"
test -z "${PILSNER_PASSWORD-}"
printf '%s\t%s\t%s\n' "$5" "$7" "$8" >> "$2/calls"
if test -f "$2/crash"; then exit 1; fi
printf '{"accepted":true}\n'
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
    assert!(rows[0].contains("\tagent.send\t"));
    assert!(rows[0].ends_with(r#"{"id":"agt_fixture","prompt":"-literal; printf danger"}"#));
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
    assert_eq!(run(&["inspect", id])["enabled"], false);
}
