use super::*;
use serde_json::json;

const BOOTSTRAP: &str = "synthetic-swarm-schedule-fixture";
const RUN_RECEIPT: &str = "swarmrun_0123456789abcdef0123456789abcdef";

fn report(lease: &str, status: &str, output: Value) -> Report {
    Report {
        lease_token: lease.into(),
        status: status.into(),
        output: Some(output),
        agent_id: None,
        session_available: false,
    }
}

fn exercise(open: impl Fn() -> Store) {
    let hub = open();
    let org = format!("swarm-{}", Uuid::new_v4().simple());
    hub.create_org(&org, "Swarm schedule test").unwrap();
    let worker = hub
        .enroll(&org, "right-worker", ["workspace".into()].into())
        .unwrap();
    let other = hub
        .enroll(&org, "other-worker", ["workspace".into()].into())
        .unwrap();
    let without_workspace = hub
        .enroll(&org, "wrong-workspace", ["elsewhere".into()].into())
        .unwrap();
    let target = HubSwarmSchedule {
        worker: Uuid::parse_str(&worker.id).unwrap(),
        schedule_id: format!("sch_{}", Uuid::new_v4().simple()),
        swarm_id: format!("swarm_{}", Uuid::new_v4()),
        target_host_id: format!("srv_{}", Uuid::new_v4().simple()),
        policy_revision: 2,
        definition_digest: "ab".repeat(32),
    };
    let doc = |target: &HubSwarmSchedule, enabled: bool, on: Value| {
        json!({
            "name":"launch", "enabled":enabled, "on":on, "run":{"target":{"workspace":"workspace"},"swarm_schedule":target}
        })
    };
    let signals =
        json!({"manual.run":{},"schedule.tick":{"every_seconds":60},"webhook.received":{}});
    let document = doc(&target, true, signals.clone());
    for (key, value) in [
        ("prompt", json!("no")),
        ("agent", json!({"provider":"mock"})),
        ("reply", json!(true)),
        ("experiment_schedule", json!({})),
    ] {
        let mut invalid = document.clone();
        invalid["run"][key] = value;
        assert!(
            Trigger::parse("launch", &invalid.to_string()).is_err(),
            "{key}"
        );
    }
    assert!(
        Trigger::parse(
            "launch",
            &doc(&target, true, json!({"github.issue_opened":{}})).to_string()
        )
        .is_err()
    );
    let mut ungranted = target.clone();
    ungranted.worker = Uuid::parse_str(&without_workspace.id).unwrap();
    assert!(
        hub.save_trigger(
            &org,
            "launch",
            &doc(&ungranted, true, signals.clone()).to_string(),
            Some(0)
        )
        .is_err()
    );
    let revision = hub
        .save_trigger(&org, "launch", &document.to_string(), Some(0))
        .unwrap();
    assert!(revision.swarm_schedule);
    let review = || {
        hub.list_triggers(&org)
            .unwrap()
            .remove(0)
            .manual_swarm
            .unwrap()
    };
    assert!(matches!(
        hub.ingest(
            &org,
            Some("launch"),
            "direct",
            Event::manual(None, String::new(), Default::default())
        ),
        Err(Fault::Invalid(_))
    ));
    let admitted = hub
        .dispatch_swarm(&org, "launch", "manual", review())
        .unwrap();
    let replay = open()
        .dispatch_swarm(&org, "launch", "manual", review())
        .unwrap();
    assert!(replay.duplicate);
    assert_eq!(admitted.run_ids, replay.run_ids);
    let run = &admitted.run_ids[0];
    let now = now_ms();
    let req = || Claim {
        trigger: "launch".into(),
        revision: 1,
        workspace: "workspace".into(),
        target: target.clone(),
    };
    let strict = json!({"trigger":"launch","revision":1,"workspace":"workspace","target":target});
    assert!(serde_json::from_value::<Claim>(strict.clone()).is_ok());
    assert!(serde_json::from_value::<Claim>(json!({
        "trigger":strict["trigger"],"revision":strict["revision"],"workspace":strict["workspace"],
        "target":strict["target"],"unexpected":true
    })).is_err());
    assert!(hub.claim(&worker.id, &worker.token, now).unwrap().is_none());
    let wrong = Claim {
        target: HubSwarmSchedule {
            policy_revision: 3,
            ..target.clone()
        },
        ..req()
    };
    assert!(
        hub.claim_swarm_schedule(&worker.id, &worker.token, wrong, now)
            .is_err()
    );
    assert!(
        hub.claim_swarm_schedule(&other.id, &other.token, req(), now)
            .is_err()
    );
    let recover = |output: Value| Recovery {
        trigger: "launch".into(),
        revision: 1,
        workspace: "workspace".into(),
        target: target.clone(),
        output,
    };
    let local_receipt = || json!({"swarmRunId":RUN_RECEIPT});
    let refused = || json!({"reason":"Host refused the Swarm schedule"});
    assert!(matches!(
        hub.recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            run,
            recover(local_receipt()),
            now
        ),
        Err(Fault::NotFound)
    ));
    let job = hub
        .claim_swarm_schedule(&worker.id, &worker.token, req(), now)
        .unwrap()
        .unwrap();
    assert_eq!(&job.run_id.to_string(), run);
    let bind = hub
        .swarm_schedule_binding(&worker.id, &worker.token, run, &job.lease_token, now)
        .unwrap();
    assert_eq!(bind.run_id, job.run_id);
    assert_eq!(bind.target, target);
    assert_eq!(bind.revision, 1);
    assert_eq!(bind.expires_ms, now + LEASE_MS);
    assert!(
        hub.execution_binding(&worker.id, &worker.token, run, &job.lease_token, now)
            .is_err()
    );
    assert!(
        hub.experiment_binding(&worker.id, &worker.token, run, &job.lease_token, now)
            .is_err()
    );
    assert!(
        hub.claim_swarm_schedule(&worker.id, &worker.token, req(), now)
            .unwrap()
            .is_none()
    );

    assert!(matches!(
        hub.recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            run,
            recover(local_receipt()),
            now
        ),
        Err(Fault::Conflict(_))
    ));

    let later = now + LEASE_MS;
    let next = open()
        .claim_swarm_schedule(&worker.id, &worker.token, req(), later)
        .unwrap()
        .unwrap();
    assert_eq!(next.run_id, job.run_id);
    assert_ne!(next.lease_token, job.lease_token);
    assert!(
        hub.swarm_schedule_binding(&worker.id, &worker.token, run, &job.lease_token, later)
            .is_err()
    );
    for output in [
        json!({"swarmRunId":RUN_RECEIPT,"prompt":"unexpected"}),
        json!({"experimentRunId": RUN_RECEIPT}),
        json!({"swarmRunId": RUN_RECEIPT.to_uppercase()}),
    ] {
        assert!(
            hub.report(
                &worker.id,
                run,
                &worker.token,
                report(&next.lease_token, "succeeded", output),
                later
            )
            .is_err()
        );
    }
    let fixed = json!({"swarmRunId":RUN_RECEIPT});
    let confirm = || report(&next.lease_token, "succeeded", fixed.clone());
    hub.report(&worker.id, run, &worker.token, confirm(), later)
        .unwrap();
    open()
        .report(
            &worker.id,
            run,
            &worker.token,
            confirm(),
            later + LEASE_MS + 1,
        )
        .unwrap();
    assert!(
        hub.report(
            &worker.id,
            run,
            &worker.token,
            report(&job.lease_token, "succeeded", fixed.clone()),
            later
        )
        .is_err()
    );

    let activity = hub.issue_key(&org, vec!["activity".into()]).unwrap();
    let detail =
        serde_json::to_value(hub.activity_run(&org, &activity.token, run).unwrap()).unwrap();
    assert_eq!(detail["swarm_schedule"], true);
    assert_eq!(detail["swarm_run_id"], RUN_RECEIPT);
    assert!(detail.get("details").is_none() && detail.get("session_url").is_none());
    let duplicate = open()
        .recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            run,
            recover(local_receipt()),
            later + LEASE_MS + 1,
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(duplicate).unwrap(),
        json!({"reported":true})
    );
    assert!(matches!(
        hub.recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            run,
            recover(refused()),
            later
        ),
        Err(Fault::Conflict(_))
    ));

    let lost = hub
        .dispatch_swarm(&org, "launch", "lost-report", review())
        .unwrap();
    let lost_run = &lost.run_ids[0];
    let lost_now = now_ms();
    let original = hub
        .claim_swarm_schedule(&worker.id, &worker.token, req(), lost_now)
        .unwrap()
        .unwrap();
    assert_eq!(&original.run_id.to_string(), lost_run);
    let expired = lost_now + LEASE_MS;
    let wrong = Recovery {
        target: HubSwarmSchedule {
            policy_revision: 3,
            ..target.clone()
        },
        ..recover(local_receipt())
    };
    assert!(matches!(
        hub.recover_swarm_schedule_report(&worker.id, &worker.token, lost_run, wrong, expired),
        Err(Fault::NotFound)
    ));
    assert!(matches!(
        hub.recover_swarm_schedule_report(
            &other.id,
            &other.token,
            lost_run,
            recover(local_receipt()),
            expired
        ),
        Err(Fault::Forbidden)
    ));
    let recovered = open()
        .recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            lost_run,
            recover(local_receipt()),
            expired,
        )
        .unwrap();
    assert!(!recovered.reported);
    let recovered = recovered.job.unwrap();
    assert_eq!(recovered.run_id, original.run_id);
    assert_ne!(recovered.lease_token, original.lease_token);
    assert!(
        hub.swarm_schedule_binding(
            &worker.id,
            &worker.token,
            lost_run,
            &recovered.lease_token,
            expired
        )
        .is_err()
    );
    assert!(
        hub.report(
            &worker.id,
            lost_run,
            &worker.token,
            report(&recovered.lease_token, "interrupted", refused()),
            expired,
        )
        .is_err()
    );

    let expired_again = expired + LEASE_MS;
    assert!(
        hub.claim_swarm_schedule(&worker.id, &worker.token, req(), expired_again)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        hub.recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            lost_run,
            recover(refused()),
            expired_again
        ),
        Err(Fault::Conflict(_))
    ));
    let replacement = open()
        .recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            lost_run,
            recover(local_receipt()),
            expired_again,
        )
        .unwrap()
        .job
        .unwrap();
    assert_eq!(replacement.run_id, original.run_id);
    hub.report(
        &worker.id,
        lost_run,
        &worker.token,
        report(&replacement.lease_token, "succeeded", local_receipt()),
        expired_again,
    )
    .unwrap();
    assert!(
        hub.recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            lost_run,
            recover(local_receipt()),
            expired_again,
        )
        .unwrap()
        .reported
    );

    assert!(revision.swarm_webhook);
    assert!(hub.rotate_webhook(&org, "launch").is_err());
    assert!(hub.rotate_webhook_at(&org, "launch", Some(2)).is_err());
    let secret = hub.rotate_webhook_at(&org, "launch", Some(1)).unwrap();
    let mut hook = Event::manual(None, "not workflow instructions".into(), Default::default());
    hook.source = "webhook.received".into();
    assert!(matches!(
        hub.webhook(&org, "launch", "untrusted", "hook", hook.clone()),
        Err(Fault::Unauthorized)
    ));
    let webhook = hub.webhook(&org, "launch", &secret, "hook", hook).unwrap();
    assert_eq!(webhook.run_ids.len(), 1);
    let due = {
        let db = hub.lock().unwrap();
        db.query_row(
            "SELECT next_schedule_ms FROM triggers WHERE org=?1 AND name='launch'",
            params![org],
            |row| row.get::<i64>(0),
        )
        .unwrap()
    };
    assert_eq!(hub.tick(due).unwrap(), 1);
    assert!(hub.claim(&worker.id, &worker.token, due).unwrap().is_none());
    let stale_review = review();
    let outstanding = hub
        .claim_swarm_schedule(&worker.id, &worker.token, req(), due)
        .unwrap()
        .unwrap();
    hub.save_trigger(
        &org,
        "launch",
        &doc(&target, false, signals).to_string(),
        Some(1),
    )
    .unwrap();
    let mut old_hook = Event::manual(None, String::new(), Default::default());
    old_hook.source = "webhook.received".into();
    assert!(matches!(
        hub.webhook(&org, "launch", &secret, "new-hook", old_hook),
        Err(Fault::Unauthorized)
    ));
    let current = hub.list_triggers(&org).unwrap().remove(0);
    assert!(current.swarm_schedule && current.manual_swarm.is_none());
    assert!(matches!(
        hub.dispatch_swarm(&org, "launch", "stale", stale_review),
        Err(Fault::Conflict(_))
    ));
    assert!(
        hub.swarm_schedule_binding(
            &worker.id,
            &worker.token,
            &outstanding.run_id.to_string(),
            &outstanding.lease_token,
            due
        )
        .is_err()
    );
    assert!(
        hub.claim_swarm_schedule(&worker.id, &worker.token, req(), due)
            .is_err()
    );
    // A disabled trigger can still reconcile an earlier lease, without granting a start.
    let outstanding_run = outstanding.run_id.to_string();
    let declined_at = due + LEASE_MS;
    let old_job = open()
        .recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            &outstanding_run,
            recover(refused()),
            declined_at,
        )
        .unwrap()
        .job
        .unwrap();
    assert_eq!(old_job.run_id, outstanding.run_id);
    assert!(
        hub.swarm_schedule_binding(
            &worker.id,
            &worker.token,
            &outstanding_run,
            &old_job.lease_token,
            declined_at,
        )
        .is_err()
    );
    hub.report(
        &worker.id,
        &outstanding_run,
        &worker.token,
        report(&old_job.lease_token, "interrupted", refused()),
        declined_at,
    )
    .unwrap();
    assert!(
        hub.recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            &outstanding_run,
            recover(refused()),
            declined_at
        )
        .unwrap()
        .reported
    );
    // Repeating the original terminal report is inert, including after trigger replacement.
    hub.report(&worker.id, run, &worker.token, confirm(), due)
        .unwrap();
    assert!(
        hub.recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            lost_run,
            recover(local_receipt()),
            due
        )
        .unwrap()
        .reported
    );
    hub.revoke_worker(&org, &worker.id).unwrap();
    assert!(matches!(
        hub.recover_swarm_schedule_report(
            &worker.id,
            &worker.token,
            lost_run,
            recover(local_receipt()),
            due
        ),
        Err(Fault::Unauthorized)
    ));
    assert!(
        hub.report(&worker.id, run, &worker.token, confirm(), due)
            .is_err()
    );
}

#[test]
fn sqlite_reviewed_swarm_schedule() {
    let root = tempfile::tempdir().unwrap();
    exercise(|| Store::open(&root.path().join("hub.db"), BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_reviewed_swarm_schedule() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}
