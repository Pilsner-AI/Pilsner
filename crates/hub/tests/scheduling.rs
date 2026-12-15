use chrono::{DateTime, SecondsFormat, Utc};
use pilsner_hub::{
    model::{Event, Trigger},
    store::{Report, Store, now_ms},
};
use serde_json::{Value, json};
use std::sync::Barrier;

const BOOTSTRAP: &str = "synthetic-calendar-bootstrap-token";
const AGENT: &str = "agt_11111111111111111111111111111111";

fn trigger(start: &str) -> String {
    format!(
        r#"name: calendar
on:
  manual.run: {{}}
  schedule.tick:
    recurrence:
      start: "{start}"
      rule: "FREQ=MINUTELY;COUNT=4"
      timezone: UTC
inputs:
  label: {{ type: string, default: scheduled }}
run:
  target: {{ workspace: fixture }}
  agent: {{ provider: fixture }}
  prompt: "${{{{ pilsner.inputs.label }}}} ${{{{ paseo.context }}}}"
  max_runtime: 10m
"#
    )
}

fn calendar_journey(open: impl Fn() -> Store) {
    let first = open();
    let second = open();
    let org = format!("calendar-{}", uuid::Uuid::new_v4().simple());
    first.create_org(&org, "Calendar fixture").unwrap();
    let due = (now_ms().div_euclid(60_000) + 2) * 60_000;
    let date = DateTime::<Utc>::from_timestamp_millis(due).unwrap();
    let yaml = trigger(&date.format("%Y-%m-%dT%H:%M:%S").to_string());
    first
        .save_trigger(&org, "calendar", &yaml, Some(0))
        .unwrap();
    second
        .save_trigger(
            &org,
            "calendar",
            &yaml.replace("default: scheduled", "default: revised"),
            Some(1),
        )
        .unwrap();
    let worker = first
        .enroll(&org, "worker", ["fixture".into()].into())
        .unwrap();
    let manual: Event = serde_json::from_value(json!({"source":"manual.run"})).unwrap();
    let manual = second
        .ingest(&org, Some("calendar"), "manual", manual)
        .unwrap();

    let now = due + 155_000;
    let gate = Barrier::new(2);
    let accepted = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            gate.wait();
            first.tick(now).unwrap()
        });
        let b = scope.spawn(|| {
            gate.wait();
            second.tick(now).unwrap()
        });
        a.join().unwrap() + b.join().unwrap()
    });
    assert_eq!(accepted, 1);
    drop(first);
    drop(second);

    let restarted = open();
    assert_eq!(restarted.tick(now).unwrap(), 0);
    let runs = restarted.activity(&org, 10, 0, None).unwrap().runs;
    assert_eq!(runs.len(), 2);
    let run = runs
        .iter()
        .find(|run| run["source"] == "schedule.tick")
        .unwrap();
    assert_eq!(run["revision"], 2);
    let manual_job = restarted
        .claim(&worker.id, &worker.token, now)
        .unwrap()
        .unwrap();
    assert_eq!(manual_job.run_id, manual.run_ids[0]);
    restarted
        .report(
            &worker.id,
            &manual_job.run_id,
            &worker.token,
            Report {
                lease_token: manual_job.lease_token,
                status: "succeeded".into(),
                output: None,
                agent_id: Some(AGENT.into()),
                session_available: true,
            },
            now,
        )
        .unwrap();
    let scheduled = restarted
        .claim(&worker.id, &worker.token, now)
        .unwrap()
        .unwrap();
    assert_eq!(run["run_id"], scheduled.run_id);
    let context: Value =
        serde_json::from_str(scheduled.prompt.strip_prefix("revised ").unwrap()).unwrap();
    assert_eq!(
        context["schedule"],
        json!({
            "trigger_id": "calendar",
            "scheduled_at": date.to_rfc3339_opts(SecondsFormat::Millis, true),
            "scheduled_at_ms": due,
            "timezone": "UTC",
        })
    );

    // The run's lease remains valid when the final occurrence is due.
    // Exhaustion survives restart.
    let next_due = due + 180_000;
    assert_eq!(restarted.tick(next_due).unwrap(), 0);
    drop(restarted);
    let resumed = open();
    assert_eq!(resumed.tick(due + 900_000).unwrap(), 0);
    assert_eq!(resumed.activity(&org, 10, 0, None).unwrap().runs.len(), 2);
}

#[test]
fn sqlite_calendar_catches_up_once_across_connections_and_restart() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("calendar.sqlite");
    calendar_journey(|| Store::open(&path, BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_calendar_catches_up_once_across_connections_and_restart() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    calendar_journey(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}

#[test]
fn invalid_yaml_does_not_mix_schedule_forms_or_allow_required_inputs() {
    let good = trigger("2027-12-15T12:07:19");
    assert!(Trigger::parse("calendar", &good).is_ok());
    for bad in [
        good.replace("    recurrence:", "    every_seconds: 60\n    recurrence:"),
        good.replace("    recurrence:", "    connection: test\n    recurrence:"),
        good.replace("  schedule.tick:", "  webhook.received:"),
        good.replace(
            "type: string, default:",
            "type: string, required: true, default:",
        ),
        good.replace(
            "      timezone: UTC",
            "      timezone: UTC\n      calendar: other",
        ),
    ] {
        assert!(Trigger::parse("calendar", &bad).is_err(), "{bad}");
    }
}
