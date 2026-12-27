use super::*;
use serde_json::json;

const BOOT: &str = "synthetic-continuation-bootstrap-token";
const AGENT: &str = "agt_11111111111111111111111111111111";
const TRIGGER: &str = r#"
name: checks
on:
  manual.run: {}
  github.issue_created: {filters: {from_users: [alice]}}
  github.issue_comment_created: {filters: {from_users: [alice]}}
  linear.issue_assigned: {filters: {from_users: [alice]}}
  linear.comment_created: {filters: {from_users: [alice]}}
inputs:
  ticket: {type: string, default: fallback}
run:
  target: {workspace: fixture}
  agent: {provider: fixture}
  prompt: original
"#;
const KEY: &str = "  continuation: {mode: key, key: 'ticket-${{ paseo.inputs.ticket }}'}\n";

fn complete(store: &Store, worker: &NewCredential, job: &Job) {
    store
        .report(
            &worker.id,
            &job.run_id,
            &worker.token,
            Report {
                lease_token: job.lease_token.clone(),
                status: "succeeded".into(),
                output: None,
                agent_id: Some(AGENT.into()),
                session_available: true,
            },
            now_ms(),
        )
        .unwrap();
}

fn exercise(open: impl Fn() -> Store) {
    let first = open();
    let org = format!("continuation-{}", Uuid::new_v4().simple());
    let other_org = format!("{org}-other");
    let setup = |org: &str, yaml: &str| {
        first.create_org(org, "Trigger test").unwrap();
        first.save_trigger(org, "checks", yaml, Some(0)).unwrap();
        first
            .enroll(org, "worker", ["fixture".into(), "elsewhere".into()].into())
            .unwrap()
    };
    let worker = setup(&org, TRIGGER);
    let manual = |db: &Store, org: &str, delivery: &str, ticket: &str| {
        let event = Event::manual(None, "".into(), [("ticket".into(), json!(ticket))].into());
        db.ingest(org, Some("checks"), delivery, event)
            .unwrap()
            .run_ids
            .remove(0)
    };
    let signed = |db: &Store, delivery: &str, source: &str, conn: &str, target: ReplyTarget| {
        let event =
            serde_json::from_value(json!({"source":source,"connection":conn,"actor":"alice"}))
                .unwrap();
        db.ingest_signed_with_reply(&org, delivery, delivery.as_bytes(), event, Some(target))
            .unwrap()
            .run_ids
            .remove(0)
    };
    let claim =
        |db: &Store, worker: &NewCredential| db.claim(&worker.id, &worker.token, now_ms()).unwrap();
    let check = |db: &Store, worker: &NewCredential, run: &str, continued: bool| {
        let job = claim(db, worker).unwrap();
        assert_eq!(job.run_id, run);
        assert_eq!(job.agent_id.as_deref(), continued.then_some(AGENT));
        complete(db, worker, &job);
    };

    // A missing conversation never groups manual arrivals, even with equal payloads.
    for delivery in ["manual-1", "manual-2"] {
        check(
            &first,
            &worker,
            &manual(&first, &org, delivery, "alpha"),
            false,
        );
    }
    let github = |db: &Store, delivery, source, conn, repo, number| {
        signed(
            db,
            delivery,
            source,
            conn,
            ReplyTarget::github(repo, number).unwrap(),
        )
    };
    let initial = github(
        &first,
        "github-1",
        "github.issue_created",
        "app",
        "Owner/Repo",
        12,
    );
    let followup = github(
        &first,
        "github-2",
        "github.issue_comment_created",
        "app",
        "owner/repo",
        12,
    );
    let unrelated = github(
        &first,
        "github-3",
        "github.issue_created",
        "app",
        "owner/repo",
        13,
    );
    let leased = claim(&first, &worker).unwrap();
    assert_eq!(leased.run_id, initial);
    check(&first, &worker, &unrelated, false);
    assert!(claim(&first, &worker).is_none());
    complete(&first, &worker, &leased);
    check(&first, &worker, &followup, true);
    let cross_connection = github(
        &first,
        "github-4",
        "github.issue_created",
        "another-app",
        "owner/repo",
        12,
    );
    check(&first, &worker, &cross_connection, false);

    let issue = "9d592e13-9224-4930-b74e-6ac24f6d37a7";
    let parent = "1f192fef-7de9-4b8a-8dc6-4c1bec079d62";
    let linear = signed(
        &first,
        "linear-1",
        "linear.issue_assigned",
        "linear",
        ReplyTarget::linear(issue, None).unwrap(),
    );
    check(&first, &worker, &linear, false);
    let linear = signed(
        &first,
        "linear-2",
        "linear.comment_created",
        "linear",
        ReplyTarget::linear(issue, Some(parent)).unwrap(),
    );
    check(&first, &worker, &linear, true);

    let keyed = format!("{TRIGGER}{KEY}");
    first.save_trigger(&org, "checks", &keyed, Some(1)).unwrap();
    check(
        &first,
        &worker,
        &manual(&first, &org, "key-1", "alpha"),
        false,
    );
    check(
        &first,
        &worker,
        &manual(&first, &org, "key-2", "beta"),
        false,
    );
    let other = setup(&other_org, &keyed);
    check(
        &first,
        &other,
        &manual(&first, &other_org, "key-1", "alpha"),
        false,
    );

    drop(first);
    let reopened = open();
    let updated = keyed.replace("prompt: original", "prompt: revised");
    reopened
        .save_trigger(&org, "checks", &updated, Some(2))
        .unwrap();
    let run = manual(&reopened, &org, "key-3", "alpha");
    let job = claim(&reopened, &worker).unwrap();
    assert_eq!(
        (
            job.run_id.as_str(),
            job.agent_id.as_deref(),
            job.prompt.as_str()
        ),
        (run.as_str(), Some(AGENT), "revised")
    );
    complete(&reopened, &worker, &job);
    manual(&reopened, &org, "key-long", &"a".repeat(513));
    assert!(claim(&reopened, &worker).is_none());

    let elsewhere = updated.replace("workspace: fixture", "workspace: elsewhere");
    reopened
        .save_trigger(&org, "checks", &elsewhere, Some(3))
        .unwrap();
    manual(&reopened, &org, "key-moved", "alpha");
    assert!(claim(&reopened, &worker).is_none());
    check(
        &reopened,
        &worker,
        &manual(&reopened, &org, "key-new", "gamma"),
        false,
    );
    let changed = elsewhere.replace("provider: fixture", "provider: other");
    reopened
        .save_trigger(&org, "checks", &changed, Some(4))
        .unwrap();
    manual(&reopened, &org, "key-changed-agent", "gamma");
    assert!(claim(&reopened, &worker).is_none());
    let new = changed.replace(KEY, "  continuation: {mode: new}\n");
    reopened
        .save_trigger(&org, "checks", &new, Some(5))
        .unwrap();
    for delivery in ["new-1", "new-2"] {
        let run = github(
            &reopened,
            delivery,
            "github.issue_created",
            "app",
            "owner/repo",
            12,
        );
        check(&reopened, &worker, &run, false);
    }

    // The previous compiler stored `new` even when the authored YAML omitted the field.
    let old = format!("{TRIGGER}  continuation: new\n");
    reopened
        .save_trigger(&org, "checks", &old, Some(6))
        .unwrap();
    reopened
        .lock()
        .unwrap()
        .execute(
            "UPDATE trigger_revisions SET authored=?2 WHERE org=?1 AND name='checks' AND version=7",
            params![org, TRIGGER],
        )
        .unwrap();
    let reopened = open();
    for delivery in ["legacy-1", "legacy-2"] {
        let run = github(
            &reopened,
            delivery,
            "github.issue_created",
            "app",
            "owner/repo",
            12,
        );
        check(&reopened, &worker, &run, false);
    }
}

#[test]
fn sqlite_scoped_trigger_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("continuation.sqlite");
    exercise(|| Store::open(&path, BOOT).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_scoped_trigger_continuation() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOT).unwrap());
}

fn reassignment(store: Store) {
    let org = "reassignment";
    store.create_org(org, "Trigger test").unwrap();
    let old = store.enroll(org, "old", ["fixture".into()].into()).unwrap();
    let next = store
        .enroll(org, "next", ["fixture".into()].into())
        .unwrap();
    store
        .save_trigger(org, "checks", &format!("{TRIGGER}{KEY}"), Some(0))
        .unwrap();
    let arrive = |delivery, ticket| {
        store
            .ingest(
                org,
                Some("checks"),
                delivery,
                Event::manual(
                    None,
                    String::new(),
                    [("ticket".into(), json!(ticket))].into(),
                ),
            )
            .unwrap()
            .run_ids
            .remove(0)
    };
    let claim = |worker: &NewCredential| store.claim(&worker.id, &worker.token, now_ms()).unwrap();

    let first = arrive("first", "alpha");
    let job = claim(&old).unwrap();
    assert_eq!(job.run_id, first);
    complete(&store, &old, &job);
    let queued = arrive("queued", "alpha");
    assert!(claim(&next).is_none());
    store
        .set_worker_permissions(&old.id, &old.token, 0, BTreeSet::new(), None)
        .unwrap();
    assert!(claim(&old).is_none());
    let job = claim(&next).unwrap();
    assert_eq!(job.run_id, queued);
    assert!(job.agent_id.is_none());
    complete(&store, &next, &job);

    let queued = arrive("queued-again", "alpha");
    let active = arrive("active", "beta");
    let interrupted = claim(&next).unwrap();
    assert_eq!(interrupted.run_id, queued);
    let other = claim(&next).unwrap();
    assert_eq!(other.run_id, active);
    store.revoke_worker(org, &next.id).unwrap();
    assert!(matches!(
        store.claim(&next.id, &next.token, now_ms()),
        Err(Fault::Unauthorized)
    ));
    let replacement = store
        .enroll(org, "replacement", ["fixture".into()].into())
        .unwrap();
    assert!(
        claim(&replacement).is_none(),
        "a possibly executed lease must never move"
    );
    let fresh = arrive("fresh", "alpha");
    let job = claim(&replacement).unwrap();
    assert_eq!(job.run_id, fresh);
    assert!(job.agent_id.is_none());
    let runs = store
        .activity(org, 20, 0, Some("interrupted"))
        .unwrap()
        .runs;
    assert!(runs.iter().any(|run| run["run_id"] == interrupted.run_id));
    assert!(runs.iter().any(|run| run["run_id"] == other.run_id));
}

#[test]
fn sqlite_trigger_worker_reassignment() {
    let dir = tempfile::tempdir().unwrap();
    reassignment(Store::open(&dir.path().join("reassignment.sqlite"), BOOT).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_trigger_worker_reassignment() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    reassignment(Store::open_postgres(&dsn, BOOT).unwrap());
}
