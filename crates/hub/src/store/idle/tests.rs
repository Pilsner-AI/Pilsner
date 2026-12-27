use super::*;

const BOOTSTRAP: &str = "synthetic-only-idle-test-bootstrap";
const AGENT: &str = "agt_11111111111111111111111111111111";
const TRIGGER: &str = "name: check
on:
  manual.run: {}
run:
  target: {workspace: fixture}
  agent: {provider: fixture}
  prompt: check
  idle_timeout: 45s
  max_runtime: 3m
";

fn exercise(open: impl Fn() -> Store) {
    let store = open();
    let org = format!("idle-{}", Uuid::new_v4().simple());
    store.create_org(&org, "Idle fixture").unwrap();
    store.save_trigger(&org, "check", TRIGGER, Some(0)).unwrap();
    let worker = store
        .enroll(&org, "runner", ["fixture".into()].into())
        .unwrap();
    let enqueue = |db: &Store, key: &str| {
        db.ingest(
            &org,
            Some("check"),
            key,
            Event::manual(None, "check".into(), BTreeMap::new()),
        )
        .unwrap()
        .run_ids
        .remove(0)
    };
    let claim = |db: &Store, at| {
        db.claim_with_projects(&worker.id, &worker.token, at, None, true, false)
            .unwrap()
            .unwrap()
    };
    let interval = |db: &Store, run: &str| -> Option<i64> {
        db.lock()
            .unwrap()
            .query_row(
                "SELECT idle_until_ms FROM run_idle WHERE run_id=?1",
                params![run],
                |r| r.get(0),
            )
            .unwrap()
    };
    let run = enqueue(&store, "observations");
    let reviewer = store.issue_key(&org, vec!["activity".into()]).unwrap();
    let details = |db: &Store, run: &str| {
        serde_json::to_value(db.activity_run(&org, &reviewer.token, run).unwrap()).unwrap()
    };
    let now = now_ms();
    assert!(
        store
            .claim(&worker.id, &worker.token, now)
            .unwrap()
            .is_none()
    );
    let first = claim(&store, now);
    assert_eq!(first.run_id, run);
    assert_eq!(first.idle_timeout_ms, Some(45_000));
    assert_eq!(interval(&store, &run), Some(now + 45_000));
    assert_eq!(details(&store, &run)["idle_deadline_ms"], now + 45_000);
    let report = |db: &Store, job: &Job, offset: i64, sample: Option<(bool, i64)>, status: &str| {
        db.report_with_projects(
            &worker.id,
            &job.run_id,
            &worker.token,
            Report {
                lease_token: job.lease_token.clone(),
                status: status.into(),
                output: None,
                agent_id: Some(AGENT.into()),
                session_available: false,
            },
            now + offset,
            ReportContext {
                grants: None,
                observation: sample.map(|(idle, sequence)| Observation { idle, sequence }),
                session_server: None,
            },
        )
    };
    report(&store, &first, 1, Some((false, 1)), "running").unwrap();
    assert_eq!(interval(&store, &run), None);
    assert!(details(&store, &run).get("idle_deadline_ms").is_none());
    // Busy agents can run silently for longer than the idle window.
    for offset in [20_000, 45_000] {
        report(&store, &first, offset, None, "running").unwrap();
    }
    report(&store, &first, 60_000, Some((true, 1)), "running").unwrap();
    report(&store, &first, 78_000, Some((true, 1)), "running").unwrap();
    assert_eq!(interval(&store, &run), Some(now + 105_000));
    report(&store, &first, 95_000, Some((true, 3)), "running").unwrap();
    assert!(report(&store, &first, 95_001, Some((false, 2)), "running").is_err());
    assert_eq!(interval(&store, &run), Some(now + 140_000));
    drop(store);

    let db = open();
    let retry = claim(&db, now + 125_000);
    assert_eq!(retry.attempt, 2);
    assert_eq!(retry.run_id, run);
    report(&db, &retry, 126_000, Some((true, 3)), "running").unwrap();
    report(&db, &retry, 139_999, None, "running").unwrap();
    assert_eq!(interval(&db, &run), Some(now + 140_000));
    assert!(matches!(
        report(&db, &retry, 140_000, None, "succeeded"),
        Err(Fault::Conflict(_))
    ));
    assert_eq!(
        db.activity(&org, 10, 0, Some("timed_out"))
            .unwrap()
            .runs
            .len(),
        1
    );

    // An unresponsive launch cannot renew its way out of its startup deadline.
    let expired = details(&db, &run);
    assert_eq!(expired["timeout_kind"], "idle");
    assert!(expired.get("idle_deadline_ms").is_none());
    assert!(expired.get("details").is_none());
    let silent = enqueue(&db, "startup");
    let now = now_ms();
    let start = claim(&db, now);
    assert_eq!(start.run_id, silent);
    let reissued = claim(&db, now + LEASE_MS);
    assert_eq!(reissued.run_id, silent);
    assert_eq!(interval(&db, &silent), Some(now + 45_000));
    db.tick(now + 45_000).unwrap();
    assert_eq!(
        db.activity(&org, 10, 0, Some("timed_out"))
            .unwrap()
            .runs
            .len(),
        2
    );
    let completed = enqueue(&db, "completion");
    let last = claim(&db, now_ms());
    assert_eq!(last.run_id, completed);
    db.report(
        &worker.id,
        &last.run_id,
        &worker.token,
        Report {
            lease_token: last.lease_token,
            status: "succeeded".into(),
            output: None,
            agent_id: Some(AGENT.into()),
            session_available: false,
        },
        now_ms(),
    )
    .unwrap();
    let count: i64 = db
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM run_idle i JOIN runs r ON r.id=i.run_id WHERE r.org=?1",
            params![org],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0, "terminal jobs should leave no active timers");
    let unclaimed = enqueue(&db, "unclaimed");
    db.tick(now_ms() + 180_000).unwrap();
    assert_eq!(details(&db, &unclaimed)["timeout_kind"], "runtime");
}

#[test]
fn sqlite_idle_deadlines() {
    let root = tempfile::tempdir().unwrap();
    exercise(|| Store::open(&root.path().join("hub.db"), BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_idle_deadlines() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}
