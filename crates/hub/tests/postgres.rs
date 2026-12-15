use pilsner_hub::{
    model::Event,
    store::{LEASE_MS, Report, Store, now_ms},
};
use std::sync::{Arc, Barrier};

const BOOTSTRAP: &str = "synthetic-postgres-bootstrap-token";
const AGENT: &str = "agt_11111111111111111111111111111111";
const TRIGGER: &str = "
name: check
on:
  manual.run: {}
  schedule.tick: { every_seconds: 60 }
  webhook.received: {}
run:
  target: { workspace: fixture }
  agent: { provider: fixture }
  prompt: test
  max_runtime: 10m
  continuation: same_revision
";

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_keeps_receipts_runs_and_worker_leases_across_connections() {
    let dsn =
        std::env::var("PILSNER_TEST_POSTGRES_URL").expect("set an isolated test database URL");
    let first = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    let second = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    let org = format!("fixture-{}", uuid::Uuid::new_v4().simple());
    first.create_org(&org, "PostgreSQL fixture").unwrap();
    let credentials = first.issue_key(&org, vec!["configure".into()]).unwrap();
    second
        .require(&org, &credentials.token, "configure")
        .unwrap();
    first.save_trigger(&org, "check", TRIGGER, Some(0)).unwrap();
    assert!(second.list_triggers(&org).unwrap()[0].enabled);
    let worker_a = first.enroll(&org, "a", ["fixture".into()].into()).unwrap();
    let worker_b = second.enroll(&org, "b", ["fixture".into()].into()).unwrap();

    let event: Event = serde_json::from_value(serde_json::json!({"source":"manual.run"})).unwrap();
    let one = first
        .ingest(&org, Some("check"), "one", event.clone())
        .unwrap();
    let repeated = second
        .ingest(&org, Some("check"), "one", event.clone())
        .unwrap();
    assert_eq!(one.run_ids, repeated.run_ids);
    assert!(repeated.duplicate);
    let two = first.ingest(&org, Some("check"), "two", event).unwrap();
    let now = now_ms();
    let gate = Arc::new(Barrier::new(2));
    let outcomes = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            gate.wait();
            first.claim(&worker_a.id, &worker_a.token, now).unwrap()
        });
        let b = scope.spawn(|| {
            gate.wait();
            second.claim(&worker_b.id, &worker_b.token, now).unwrap()
        });
        (a.join().unwrap(), b.join().unwrap())
    });
    let (lease, owner, other) = match outcomes {
        (Some(job), None) => (job, worker_a, worker_b),
        (None, Some(job)) => (job, worker_b, worker_a),
        result => panic!("expected one claimant, got {result:?}"),
    };
    assert_eq!(lease.run_id, one.run_ids[0]);
    let expired = now + LEASE_MS;
    assert!(
        second
            .claim(&other.id, &other.token, expired)
            .unwrap()
            .is_none()
    );
    let retried = second
        .claim(&owner.id, &owner.token, expired)
        .unwrap()
        .unwrap();
    let report = Report {
        lease_token: retried.lease_token,
        status: "succeeded".into(),
        output: None,
        agent_id: Some(AGENT.into()),
        session_available: true,
    };
    first
        .report(
            &owner.id,
            &lease.run_id,
            &owner.token,
            report.clone(),
            expired + 1,
        )
        .unwrap();
    second
        .report(&owner.id, &lease.run_id, &owner.token, report, expired + 1)
        .unwrap();
    assert!(
        second
            .claim(&other.id, &other.token, expired + 2)
            .unwrap()
            .is_none()
    );
    let continued = second
        .claim(&owner.id, &owner.token, expired + 2)
        .unwrap()
        .unwrap();
    assert_eq!(continued.run_id, two.run_ids[0]);
    assert_eq!(continued.agent_id.as_deref(), Some(AGENT));
    assert_eq!(
        first
            .activity(&org, 10, 0, Some("succeeded"))
            .unwrap()
            .runs
            .len(),
        1
    );

    let key = first.rotate_webhook(&org, "check").unwrap();
    let webhook: Event =
        serde_json::from_value(serde_json::json!({"source":"webhook.received"})).unwrap();
    let manual = second
        .webhook(&org, "check", &key, "synthetic-hook", webhook)
        .unwrap();
    assert_eq!(manual.run_ids.len(), 1);
    assert_eq!(first.tick(now + 61_000).unwrap(), 1);
    assert_eq!(second.tick(now + 125_000).unwrap(), 0);

    drop(first);
    drop(second);
    let reopened = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    assert_eq!(reopened.activity(&org, 10, 0, None).unwrap().runs.len(), 4);
}
