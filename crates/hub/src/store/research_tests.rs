use super::*;

const BOOTSTRAP: &str = "synthetic-research-review-fixture";

fn exercise(open: impl Fn() -> Store) {
    let author = open();
    let org = format!("measure-{}", Uuid::new_v4().simple());
    author.create_org(&org, "Measurement lab").unwrap();
    let worker = author
        .enroll(&org, "worker", ["repo".into()].into())
        .unwrap();
    let schedule = format!("sch_{}", Uuid::new_v4().simple());
    let host = format!("srv_{}", Uuid::new_v4().simple());
    let document = |experiment: &str| {
        serde_json::json!({
        "name":"bench","on":{"manual.run":{}},
        "run":{"target":{"workspace":"repo"},"experiment_schedule":{
            "worker":worker.id, "target_host_id":host, "schedule_id":schedule, "experiment_id":experiment
        }}
    }).to_string()
    };
    author
        .save_trigger(&org, "bench", &document("first"), Some(0))
        .unwrap();
    let reader = open();
    let review = || {
        reader
            .list_triggers(&org)
            .unwrap()
            .remove(0)
            .manual_research
            .unwrap()
    };
    let previous = review();
    let first = reader
        .dispatch_research(&org, "bench", "a", review())
        .unwrap();
    assert!(!first.duplicate);
    assert_eq!(first.run_ids.len(), 1);
    let replay = reader
        .dispatch_research(&org, "bench", "a", review())
        .unwrap();
    assert!(replay.duplicate);
    assert_eq!(replay.run_ids, first.run_ids);
    assert_eq!(replay.receipt_id, first.receipt_id);
    author
        .save_trigger(&org, "bench", &document("second"), Some(1))
        .unwrap();
    assert!(matches!(
        reader.dispatch_research(&org, "bench", "b", previous),
        Err(Fault::Conflict(_))
    ));
    // A delivery for the old revision cannot masquerade as a receipt for the new one.
    assert!(matches!(
        reader.dispatch_research(&org, "bench", "a", review()),
        Err(Fault::Conflict(_))
    ));
    let next = reader
        .dispatch_research(&org, "bench", "b", review())
        .unwrap();
    assert!(!next.duplicate);
    assert_ne!(next.run_ids, first.run_ids);
    let reopened = open();
    let replay = reopened
        .dispatch_research(&org, "bench", "b", review())
        .unwrap();
    assert!(replay.duplicate);
    assert_eq!(replay.run_ids, next.run_ids);
    let count: i64 = reopened
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM runs WHERE org=?1",
            params![org],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn sqlite_reviewed_research_dispatch() {
    let root = tempfile::tempdir().unwrap();
    exercise(|| Store::open(&root.path().join("hub.db"), BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_reviewed_research_dispatch() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}
