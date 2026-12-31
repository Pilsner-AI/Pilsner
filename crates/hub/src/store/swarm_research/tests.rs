use super::*;
use serde_json::json;

const BOOTSTRAP: &str = "synthetic-swarm-offer-bootstrap";
const ATTEMPT: &str = "swarmattempt_1234567890abcdef1234567890abcdef";

fn exercise(open: impl Fn() -> Store) {
    let a = open();
    let b = open();
    let org = format!("offer-{}", Uuid::new_v4().simple());
    a.create_org(&org, "Swarm offer").unwrap();
    let other_org = format!("other-{}", Uuid::new_v4().simple());
    a.create_org(&other_org, "Other organization").unwrap();
    let operator = a.issue_key(&org, vec!["dispatch".into()]).unwrap();
    let viewer = a.issue_key(&org, vec!["activity".into()]).unwrap();
    let foreign = a.issue_key(&other_org, vec!["dispatch".into()]).unwrap();
    let worker = a.enroll(&org, "worker", ["repo".into()].into()).unwrap();
    let other_worker = a.enroll(&org, "other", ["repo".into()].into()).unwrap();
    let schedule = format!("sch_{}", Uuid::new_v4().simple());
    let host = format!("srv_{}", Uuid::new_v4().simple());
    let doc = |name: &str, exp: &str, runtime: &str, sources: Value| {
        json!({
            "name":name, "on":sources, "run":{"target":{"workspace":"repo"},
            "max_runtime":runtime,"notify":"workflow-receiver","experiment_schedule":{
            "worker":worker.id, "target_host_id":host, "schedule_id":schedule, "experiment_id":exp
        }}})
        .to_string()
    };
    let save = |rev| {
        a.save_trigger(
            &org,
            "bench",
            &doc("bench", "fixture", "30m", json!({"manual.run":{}})),
            Some(rev),
        )
    };
    save(0).unwrap();
    a.save_trigger(
        &org,
        "fast",
        &doc("fast", "fixture", "30s", json!({"manual.run":{}})),
        Some(0),
    )
    .unwrap();
    a.save_trigger(
        &org,
        "mixed",
        &doc(
            "mixed",
            "fixture",
            "30m",
            json!({"manual.run":{}, "schedule.tick":{"every_seconds":60}}),
        ),
        Some(0),
    )
    .unwrap();
    let review = |name: &str| {
        b.list_triggers(&org)
            .unwrap()
            .into_iter()
            .find(|item| item.name == name)
            .unwrap()
            .manual_research
            .unwrap()
    };
    let now = now_ms();
    let issue = |key| {
        a.issue_swarm_research_offer(&org, "bench", &operator.token, key, review("bench"), || now)
    };
    let claim = |db: &Store, offer: &Offer, at| {
        db.claim_swarm_research_offer(
            &worker.id,
            &worker.token,
            &offer.run_id.to_string(),
            offer,
            ATTEMPT,
            || at,
        )
    };
    assert!(matches!(
        a.issue_swarm_research_offer(&org, "bench", &viewer.token, "no", review("bench"), || now),
        Err(Fault::Forbidden)
    ));
    assert!(matches!(
        a.issue_swarm_research_offer(&org, "bench", &foreign.token, "no", review("bench"), || now),
        Err(Fault::Unauthorized)
    ));
    assert!(matches!(
        a.issue_swarm_research_offer(
            &org,
            "mixed",
            &operator.token,
            "mixed",
            review("mixed"),
            || now
        ),
        Err(Fault::Conflict(_))
    ));

    let first = issue("same").unwrap();
    let notification = |run: &Uuid| {
        let activity = b
            .activity_run(&org, &viewer.token, &run.to_string())
            .unwrap();
        serde_json::to_value(activity).unwrap()["reply_state"].clone()
    };
    assert!(notification(&first.run_id).is_null());
    assert_eq!(first.expires_ms, now + TTL_MS);
    assert_eq!(first, issue("same").unwrap());
    let fast = a
        .issue_swarm_research_offer(
            &org,
            "fast",
            &operator.token,
            "short",
            review("fast"),
            || now,
        )
        .unwrap();
    assert_eq!(fast.expires_ms, now + 30_000);
    assert!(matches!(
        claim(&a, &fast, fast.expires_ms),
        Err(Fault::Conflict(_))
    ));
    let generic_poll = |at, experiment_only| {
        a.claim_job(
            &worker.id,
            &worker.token,
            at,
            None,
            ClaimFeatures {
                experiment_schedules: vec![schedule.clone()],
                experiment_only,
                ..Default::default()
            },
        )
    };
    assert!(generic_poll(now, true).unwrap().is_none());
    assert!(generic_poll(now, false).unwrap().is_none());
    assert!(
        a.claim_steering(
            &worker.id,
            &worker.token,
            &first.run_id.to_string(),
            "not-a-lease",
            now,
            true
        )
        .unwrap()
        .is_none()
    );
    let ordinary = b
        .dispatch_research(&org, "bench", "same", review("bench"))
        .unwrap();
    let ordinary_id = &ordinary.run_ids[0];
    assert_ne!(*ordinary_id, first.run_id.to_string());
    let ordinary_job = generic_poll(now + 1, true).unwrap().unwrap();
    assert_eq!(&ordinary_job.run_id, ordinary_id);
    let grant_details: String = a
        .lock()
        .unwrap()
        .query_row(
            "SELECT receipt FROM runs WHERE id=?1",
            params![first.run_id.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(a.replay_event(&org, BOOTSTRAP, &grant_details).is_err());

    let mut changed = first.clone();
    changed.workspace = "other".into();
    assert!(matches!(claim(&b, &changed, now), Err(Fault::NotFound)));
    assert!(matches!(
        b.claim_swarm_research_offer(
            &other_worker.id,
            &other_worker.token,
            &first.run_id.to_string(),
            &first,
            ATTEMPT,
            || now
        ),
        Err(Fault::NotFound)
    ));
    assert!(matches!(
        b.claim_swarm_research_offer(
            &worker.id,
            &operator.token,
            &first.run_id.to_string(),
            &first,
            ATTEMPT,
            || now
        ),
        Err(Fault::Unauthorized)
    ));
    assert!(matches!(
        b.claim_swarm_research_offer(
            &worker.id,
            &worker.token,
            &first.run_id.to_string(),
            &first,
            "not-an-attempt",
            || now
        ),
        Err(Fault::Invalid(_))
    ));

    let barrier = std::sync::Barrier::new(2);
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| {
            barrier.wait();
            claim(&a, &first, now + 2)
        });
        let two = scope.spawn(|| {
            barrier.wait();
            claim(&b, &first, now + 2)
        });
        (one.join().unwrap(), two.join().unwrap())
    });
    let job = match (one, two) {
        (Ok(job), Err(Fault::Conflict(_))) | (Err(Fault::Conflict(_)), Ok(job)) => job,
        _ => panic!("exactly one worker claim must obtain a lease"),
    };
    assert_eq!(job.attempt, 1);
    assert_eq!(job.experiment_schedule.as_ref(), Some(&first.target));
    assert_eq!(job.run_id, first.run_id.to_string());
    assert_eq!(notification(&first.run_id), "waiting");
    assert_eq!(
        a.experiment_binding(
            &worker.id,
            &worker.token,
            &job.run_id,
            &job.lease_token,
            now + 3
        )
        .unwrap()
        .target,
        first.target
    );
    assert!(matches!(
        b.cancel_swarm_research_offer(&org, "bench", &operator.token, &first, now),
        Err(Fault::Conflict(_))
    ));
    assert!(matches!(
        claim(&open(), &first, now + LEASE_MS + 3),
        Err(Fault::Conflict(_))
    ));
    let recovered = generic_poll(now + LEASE_MS + 3, true).unwrap().unwrap();
    assert_eq!(recovered.run_id, *ordinary_id); // only the ordinary run can recover
    assert!(generic_poll(now + LEASE_MS + 3, false).unwrap().is_none());
    assert_eq!(first, issue("same").unwrap());

    let canceled = issue("cancel").unwrap();
    assert!(matches!(
        b.cancel_swarm_research_offer(&org, "fast", &operator.token, &canceled, now),
        Err(Fault::NotFound)
    ));
    b.cancel_swarm_research_offer(&org, "bench", &operator.token, &canceled, now)
        .unwrap();
    b.cancel_swarm_research_offer(&org, "bench", &operator.token, &canceled, now)
        .unwrap();
    assert!(matches!(claim(&a, &canceled, now), Err(Fault::Conflict(_))));
    assert!(notification(&canceled.run_id).is_null());
    let reported = issue("reported").unwrap();
    let reported_job = claim(&b, &reported, now + 4).unwrap();
    a.report(
        &worker.id,
        &reported_job.run_id,
        &worker.token,
        Report {
            lease_token: reported_job.lease_token,
            status: "succeeded".into(),
            agent_id: None,
            output: Some(json!({"experimentRunId": format!("exprun_schedule_{}", "d".repeat(64))})),
            session_available: false,
        },
        now + 5,
    )
    .unwrap();
    assert_eq!(notification(&reported.run_id), "ready");
    assert!(matches!(
        claim(&a, &reported, now + 6),
        Err(Fault::Conflict(_))
    ));

    let expired = issue("expire").unwrap();
    assert!(matches!(
        claim(&a, &expired, expired.expires_ms),
        Err(Fault::Conflict(_))
    ));
    assert_eq!(
        expired,
        b.issue_swarm_research_offer(
            &org,
            "bench",
            &operator.token,
            "expire",
            review("bench"),
            || now + TTL_MS + 1
        )
        .unwrap()
    );
    let stale_review = review("bench");
    let stale = issue("stale").unwrap();
    save(1).unwrap();
    assert!(matches!(claim(&a, &stale, now), Err(Fault::Conflict(_))));
    assert!(matches!(issue("stale"), Err(Fault::Conflict(_))));
    assert_eq!(
        stale,
        b.issue_swarm_research_offer(
            &org,
            "bench",
            &operator.token,
            "stale",
            stale_review,
            || now
        )
        .unwrap()
    );

    let stale_grant = issue("stale-grant").unwrap();
    let enroller = a.issue_key(&org, vec!["daemons:enroll".into()]).unwrap();
    let (enrollment, _) = a.issue_enrollment(&enroller.token, now_ms).unwrap();
    a.set_worker_permissions(
        &worker.id,
        &worker.token,
        0,
        ["repo".into(), "other".into()].into(),
        Some(&enrollment),
    )
    .unwrap();
    assert!(matches!(
        claim(&b, &stale_grant, now),
        Err(Fault::Conflict(_))
    ));
    // Fill the worker's outstanding reservation budget. Cancellation returns a slot
    // without allowing the canceled offer to be consumed later.
    let latest = now + TTL_MS + 1;
    let capped_issue = |key: &str| {
        a.issue_swarm_research_offer(&org, "bench", &operator.token, key, review("bench"), || {
            latest
        })
    };
    let waiting: Vec<_> = (0..MAX_WAITING)
        .map(|n| capped_issue(&format!("queued-{n}")).unwrap())
        .collect();
    assert!(matches!(capped_issue("full"), Err(Fault::RateLimit)));
    a.cancel_swarm_research_offer(&org, "bench", &operator.token, &waiting[0], latest)
        .unwrap();
    let revoked = capped_issue("before-revoke").unwrap();
    a.revoke_worker(&org, &worker.id).unwrap();
    assert!(matches!(claim(&b, &revoked, now), Err(Fault::Unauthorized)));
    assert_eq!(revoked, issue("before-revoke").unwrap());
    assert!(matches!(issue("after-revoke"), Err(Fault::Conflict(_))));
}

#[test]
fn sqlite_swarm_research_offer() {
    let root = tempfile::tempdir().unwrap();
    exercise(|| Store::open(&root.path().join("hub.db"), BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_swarm_research_offer() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}
