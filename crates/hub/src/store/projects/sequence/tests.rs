use super::*;
use crate::store::projects::routing::{Destination, Selector};
use serde_json::json;

const BOOTSTRAP: &str = "synthetic-sequence-deadline-bootstrap";
const WORKSPACE: &str = "ws_11111111111111111111111111111111";
const AGENT: &str = "agt_11111111111111111111111111111111";

struct Fixture {
    store: Store,
    org: String,
    auth: String,
    worker: NewCredential,
    grants: ProjectGrants,
    _root: tempfile::TempDir,
}

impl Fixture {
    fn new(store: Store) -> Self {
        let root = tempfile::tempdir().unwrap();
        let org = format!("sequence-deadlines-{}", Uuid::new_v4().simple());
        store.create_org(&org, "Sequence deadline fixture").unwrap();
        let auth = store
            .issue_key(&org, vec!["configure".into(), "runs:dispatch".into()])
            .unwrap()
            .token;
        let worker = store
            .enroll(&org, "runner", [WORKSPACE.into()].into())
            .unwrap();
        let path = root.path().join("grants.json");
        std::fs::write(&path, json!({"version":1,"projects":[{
            "organization":org,"projectSlug":"fixture","environments":{
                "env":{"daemon":"runner","cwd":"/synthetic","workspaceId":WORKSPACE,"providers":["codex"]},
            }
        }]}).to_string()).unwrap();
        let grants = ProjectGrants::open(&path).unwrap();
        Self {
            store,
            org,
            auth,
            worker,
            grants,
            _root: root,
        }
    }

    fn admit(
        &self,
        name: &str,
        workflow: &str,
        first: &str,
        first_idle: Option<&str>,
    ) -> (String, i64) {
        self.install(name, workflow, first, first_idle, true);
        assert!(self.claim(now_ms()).is_none()); // Advertise support for the indexed workspace.
        let (_, run, _) = self.dispatch(name);
        let at = self
            .store
            .lock()
            .unwrap()
            .query_row(
                "SELECT created_ms FROM runs WHERE id=?1",
                params![run],
                |r| r.get(0),
            )
            .unwrap();
        (run, at)
    }

    fn install(
        &self,
        name: &str,
        workflow: &str,
        first: &str,
        first_idle: Option<&str>,
        multi: bool,
    ) -> serde_json::Value {
        let routing = Routing {
            environment: Selector::Literal("env".into()),
            agent: Selector::Literal("default".into()),
            environments: BTreeMap::from([(
                "env".into(),
                Destination {
                    daemon: "runner".into(),
                    workspace: WORKSPACE.into(),
                    cwd: "/synthetic".into(),
                },
            )]),
            agents: BTreeMap::from([(
                "default".into(),
                serde_json::from_value(json!({"provider":"codex"})).unwrap(),
            )]),
            reachable: None,
        };
        let installed = self
            .store
            .install_project(
                &self.org,
                &self.auth,
                Bundle {
                    project: "fixture".into(),
                    authored: name.into(),
                    workflows: vec![Install {
                        trigger: "deploy".into(),
                        inputs: Default::default(),
                        routing: routing.clone(),
                        prompt: "first".into(),
                        max_runtime: first.into(),
                        idle_timeout: first_idle.map(str::to_owned),
                        sequence: multi.then_some(Sequence {
                            values: BTreeMap::new(),
                            max_runtime: workflow.into(),
                            steps: vec![
                                StepSpec {
                                    id: "first".into(),
                                    condition: None,
                                    routing: routing.clone(),
                                    prompt: "first".into(),
                                    output_schema: None,
                                    max_runtime: first.into(),
                                    idle_timeout: first_idle.map(str::to_owned),
                                },
                                StepSpec {
                                    id: "next".into(),
                                    condition: None,
                                    routing,
                                    prompt: "next".into(),
                                    output_schema: None,
                                    max_runtime: "2m".into(),
                                    idle_timeout: Some("45s".into()),
                                },
                            ],
                        }),
                    }],
                },
            )
            .unwrap();
        serde_json::to_value(installed).unwrap()
    }

    fn dispatch(&self, name: &str) -> (String, String, &'static str) {
        let Outcome::Dispatch {
            receipt,
            run,
            status,
        } = self
            .store
            .public_manual_dispatch(Dispatch {
                project: "fixture",
                grants: &self.grants,
                org: &self.org,
                auth: &self.auth,
                name: "deploy",
                expected: None,
                delivery: name,
                event: Event::manual(None, String::new(), BTreeMap::new()),
            })
            .unwrap()
        else {
            panic!("fixture dispatch failed")
        };
        (receipt, run, status)
    }

    fn claim(&self, at: i64) -> Option<Job> {
        self.store
            .claim_with_projects(
                &self.worker.id,
                &self.worker.token,
                at,
                Some(&self.grants),
                true,
                false,
            )
            .unwrap()
    }

    fn report(
        &self,
        job: &Job,
        report: Report,
        at: i64,
        observation: Option<idle::Observation>,
    ) -> Result<()> {
        self.store.report_with_projects(
            &self.worker.id,
            &job.run_id,
            &self.worker.token,
            report,
            at,
            ReportContext {
                grants: Some(&self.grants),
                observation,
                session_server: None,
            },
        )
    }

    fn state(&self, run: &str) -> (String, Vec<String>) {
        let db = self.store.lock().unwrap();
        let state = db
            .query_row("SELECT state FROM runs WHERE id=?1", params![run], |r| {
                r.get(0)
            })
            .unwrap();
        let steps = db
            .query(
                "SELECT state FROM project_run_steps WHERE run_id=?1 ORDER BY position",
                params![run],
                |r| r.get(0),
            )
            .unwrap();
        (state, steps)
    }

    fn timer(&self, run: &str) -> Option<(Option<i64>, Option<i64>)> {
        self.store
            .lock()
            .unwrap()
            .query_row(
                "SELECT idle_until_ms,last_sequence FROM run_idle WHERE run_id=?1",
                params![run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .unwrap()
    }
}

fn response(job: &Job, status: &str) -> Report {
    Report {
        status: status.into(),
        lease_token: job.lease_token.clone(),
        output: None,
        agent_id: Some(AGENT.into()),
        session_available: status == "succeeded",
    }
}

fn deadlines(store: Store) {
    let f = Fixture::new(store);
    for (name, workflow, step, idle, span, state) in [
        ("step", "2m", "1m", None, 60_000, "failed"),
        ("workflow", "1m", "2m", None, 60_000, "timed_out"),
        ("idle", "2m", "1m", Some("10s"), 10_000, "failed"),
        ("coincident", "1m", "1m", Some("1m"), 60_000, "timed_out"),
    ] {
        let (run, at) = f.admit(name, workflow, step, idle);
        let job = f.claim(at).unwrap();
        assert_ne!(job.run_id, run);
        let until = at + span;
        f.store.tick(until - 1).unwrap();
        assert_eq!(f.state(&run).0, "leased", "{name}");
        f.store.tick(until).unwrap();
        assert_eq!(
            f.state(&run),
            (state.into(), vec!["timed_out".into(), "skipped".into()]),
            "{name}"
        );
        assert_eq!(f.timer(&run), None);
        assert!(f.claim(until).is_none());
        assert!(matches!(
            f.report(&job, response(&job, "succeeded"), until, None),
            Err(Fault::Conflict(_))
        ));
    }
}

fn successor_and_retry(store: Store) {
    let f = Fixture::new(store);
    let (run, at) = f.admit("successor", "1m", "1m", Some("45s"));
    let first = f.claim(at).unwrap();
    f.report(
        &first,
        response(&first, "running"),
        at + 20_000,
        Some(idle::Observation {
            idle: false,
            sequence: 17,
        }),
    )
    .unwrap();
    assert_eq!(f.timer(&run), Some((None, Some(17))));
    let mut report = response(&first, "succeeded");
    report.output = Some(json!({"fixture":"first"}));
    f.report(&first, report.clone(), at + 40_000, None).unwrap();
    assert_eq!(f.timer(&run), Some((None, None)));
    let next = f.claim(at + 40_000).unwrap();
    assert_ne!(next.run_id, first.run_id);
    assert_eq!(next.attempt, 1);
    assert!(next.agent_id.is_none());
    assert_eq!(next.deadline_ms, at + 60_000);
    assert_eq!(f.timer(&run), Some((Some(at + 60_000), None)));
    f.report(
        &next,
        response(&next, "running"),
        at + 40_001,
        Some(idle::Observation {
            idle: true,
            sequence: 0,
        }),
    )
    .unwrap();
    assert_eq!(f.timer(&run), Some((Some(at + 60_000), Some(0))));
    let mut changed = report.clone();
    changed.output = Some(json!({"fixture":"changed"}));
    assert!(matches!(
        f.report(&first, changed, at + 40_001, None),
        Err(Fault::Conflict(_))
    ));
    f.report(&first, report.clone(), at + 40_001, None).unwrap();
    assert_eq!(
        f.state(&run),
        ("running".into(), vec!["succeeded".into(), "active".into()])
    );
    // At exact equality, the successor expires; the completed first step
    // still accepts its identical report without opening another lease.
    f.report(&first, report, at + 60_000, None).unwrap();
    assert_eq!(
        f.state(&run),
        (
            "timed_out".into(),
            vec!["succeeded".into(), "timed_out".into()]
        )
    );
    assert_eq!(f.timer(&run), None);
    assert!(f.claim(at + 60_000).is_none());
}

fn execution_leases(store: Store, session: bool) {
    let f = Fixture::new(store);
    let (run, at) = f.admit("tool-reclaim", "5m", "3m", None);
    let claim = |time| {
        f.store
            .claim_job(
                &f.worker.id,
                &f.worker.token,
                time,
                Some(&f.grants),
                ClaimFeatures {
                    idle: true,
                    output: true,
                    execution_mcp: !session,
                    session_mcp: session,
                    trigger_mcp: false,
                    implicit_replies: false,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap()
    };
    fn access(job: &Job) -> &ExecutionMcp {
        job.session_mcp
            .as_ref()
            .or(job.execution_mcp.as_ref())
            .unwrap()
    }
    let finish = |job: &Job, time| {
        let cap = access(job);
        let scope = if session {
            execution_mcp::Scope::Session(
                cap.path
                    .strip_prefix("/agent-sessions/")
                    .unwrap()
                    .strip_suffix("/mcp")
                    .unwrap(),
            )
        } else {
            execution_mcp::Scope::Execution(&job.run_id)
        };
        f.store
            .finish_execution(scope, &job.run_id, &cap.token, None, &f.grants, time)
    };
    let first = claim(at);
    let expired = at + LEASE_MS;
    assert!(matches!(finish(&first, expired), Err(Fault::Conflict(_))));
    let replacement = claim(expired);
    assert_eq!(first.run_id, replacement.run_id);
    assert_eq!(first.prompt, replacement.prompt);
    assert_eq!(access(&first).path, access(&replacement).path);
    assert_ne!(access(&first).token, access(&replacement).token);
    assert!(matches!(
        finish(&first, expired + 1),
        Err(Fault::Unauthorized)
    ));
    assert_eq!(f.state(&run).1, ["active", "waiting"]);

    // Reclaiming with an ordinary worker explicitly removes delegated access.
    let ordinary = f.claim(expired + LEASE_MS).unwrap();
    assert_eq!(ordinary.run_id, replacement.run_id);
    assert_eq!(ordinary.prompt, replacement.prompt);
    assert!(ordinary.execution_mcp.is_none() && ordinary.session_mcp.is_none());
    assert!(matches!(
        finish(&replacement, expired + LEASE_MS + 1),
        Err(Fault::Unauthorized)
    ));
    f.report(
        &ordinary,
        response(&ordinary, "succeeded"),
        expired + LEASE_MS + 2,
        None,
    )
    .unwrap();
    let last = claim(expired + LEASE_MS + 3);
    assert_ne!(last.run_id, first.run_id);
    assert_ne!(access(&last).path, access(&first).path);
    let now = expired + LEASE_MS + 4;
    finish(&last, now).unwrap();
    finish(&last, now + 1).unwrap();
    assert_eq!(f.state(&run).0, "succeeded");
    assert!(matches!(
        finish(&last, last.deadline_ms),
        Err(Fault::Unauthorized)
    ));

    let (_, start) = f.admit("worker-completes", "2m", "1m", None);
    let delegated = claim(start);
    f.report(&delegated, response(&delegated, "failed"), start + 1, None)
        .unwrap();
    assert!(matches!(
        finish(&delegated, start + 2),
        Err(Fault::Unauthorized)
    ));
}

fn missing_step(store: Store) {
    let f = Fixture::new(store);
    let (run, at) = f.admit("incomplete", "2m", "1m", None);
    let first = f.claim(at).unwrap();
    f.store
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM project_run_steps WHERE run_id=?1 AND position=1",
            params![run],
        )
        .unwrap();
    // The public run must not look successfully finished if its next job is missing.
    assert!(matches!(
        f.report(&first, response(&first, "succeeded"), at + 1, None),
        Err(Fault::Internal)
    ));
    assert_eq!(f.state(&run), ("leased".into(), vec!["active".into()]));
    let db = f.store.lock().unwrap();
    assert!(matches!(
        replay_permitted(&db, &run, &f.grants, &f.org),
        Err(Fault::Internal)
    ));
    db.execute(
        "DELETE FROM project_run_steps WHERE run_id=?1",
        params![run],
    )
    .unwrap();
    assert!(active_binding(&db, &f.org, &run).is_err());
    assert!(worker_job(&db, &run).is_err());
}

fn migration(open: impl Fn() -> anyhow::Result<Store>) {
    let mut fixture = Fixture::new(open().unwrap());
    assert!(fixture.claim(now_ms()).is_none());
    let mut single_fixture = Fixture::new(fixture.store.clone());
    assert!(single_fixture.claim(now_ms()).is_none());
    let single = single_fixture.install("old-single", "5m", "3m", None, false);
    let (single_receipt, single_run, _) = single_fixture.dispatch("single");
    let single_job = single_fixture.claim(now_ms()).unwrap();
    assert_eq!(single_job.run_id, single_run);
    single_fixture
        .report(
            &single_job,
            response(&single_job, "succeeded"),
            now_ms(),
            None,
        )
        .unwrap();

    let multi = fixture.install("old-multi", "5m", "3m", None, true);
    let (receipt, run, _) = fixture.dispatch("leased");
    let leased_at = now_ms();
    let first = fixture.claim(leased_at).unwrap();
    let (queued_receipt, queued_run, _) = fixture.dispatch("queued");
    let ids = |store: &Store, run: &str| -> Vec<String> {
        store
            .lock()
            .unwrap()
            .query(
                "SELECT job_id FROM project_run_steps WHERE run_id=?1 ORDER BY position",
                params![run],
                |r| r.get(0),
            )
            .unwrap()
    };
    let old_ids = ids(&fixture.store, &run);
    let queued_ids = ids(&fixture.store, &queued_run);
    assert_eq!(old_ids[0], first.run_id);
    let set_version = |db: &Connection, version: i64| {
        if db.is_sqlite() {
            db.batch(&format!("PRAGMA user_version = {version}"))
                .unwrap();
        } else {
            db.execute(
                "UPDATE pilsner_hub_schema_version SET version=?1 WHERE singleton=TRUE",
                params![version],
            )
            .unwrap();
        }
    };
    let read_version = |db: &Connection| -> i64 {
        let sql = if db.is_sqlite() {
            "PRAGMA user_version"
        } else {
            "SELECT version FROM pilsner_hub_schema_version WHERE singleton=TRUE"
        };
        db.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    {
        let db = fixture.store.lock().unwrap();
        db.batch(
            "DROP TABLE workflow_notices; DROP TABLE workflow_outcomes; DROP INDEX runs_conversation;
                  DROP INDEX hub_swarm_schedule_jobs; ALTER TABLE runs DROP COLUMN swarm_schedule;
                  ALTER TABLE runs DROP COLUMN experiment_schedule; ALTER TABLE runs DROP COLUMN conversation_key;
                  DROP TABLE execution_attachments;
                  DROP INDEX project_step_capability_sessions;
                  ALTER TABLE project_run_steps DROP COLUMN capability_session_id;
                  ALTER TABLE project_run_steps DROP COLUMN capability_scope;
                  ALTER TABLE project_run_steps DROP COLUMN execution_verifier;
                  ALTER TABLE project_run_steps DROP COLUMN execution_deadline_ms;
                  ALTER TABLE project_run_sequences DROP COLUMN value_sources;
                  ALTER TABLE project_run_sequences DROP COLUMN final_values;
                  DROP TABLE project_step_candidates;
                  ALTER TABLE project_run_steps DROP COLUMN condition_source;
                  ALTER TABLE project_run_sequences DROP COLUMN resolved_inputs;
                  ALTER TABLE project_run_steps DROP COLUMN output_schema;
                  ALTER TABLE project_run_steps DROP COLUMN output_json;
                  ALTER TABLE project_run_steps DROP COLUMN deferred_prompt;
                  ALTER TABLE project_run_sequences DROP COLUMN prompt_bytes;",
        )
        .unwrap();
        set_version(&db, 14);
        assert_eq!(read_version(&db), 14);
    }
    drop(single_fixture.store);
    drop(fixture.store);
    fixture.store = open().unwrap();
    assert_eq!(read_version(&fixture.store.lock().unwrap()), VERSION);
    assert_eq!(ids(&fixture.store, &run), old_ids);
    assert_eq!(ids(&fixture.store, &queued_run), queued_ids);
    assert_eq!(fixture.install("old-multi", "5m", "3m", None, true), multi);
    assert_eq!(
        {
            single_fixture.store = fixture.store.clone();
            assert_eq!(
                single_fixture.install("old-single", "5m", "3m", None, false),
                single
            );
            single_fixture.dispatch("single")
        },
        (single_receipt, single_run, "succeeded")
    );
    assert_eq!(
        fixture.dispatch("leased"),
        (receipt.clone(), run.clone(), "running")
    );
    assert_eq!(
        fixture.dispatch("queued"),
        (queued_receipt.clone(), queued_run.clone(), "running")
    );
    let queued = fixture.claim(leased_at + 1).unwrap();
    assert_eq!(queued.run_id, queued_ids[0]);
    assert_eq!(queued.prompt, "first");
    assert!(queued.output_schema.is_none());
    assert!(fixture.claim(leased_at + 1).is_none());
    let terminal = response(&first, "succeeded");
    fixture
        .report(&first, terminal.clone(), leased_at + 2, None)
        .unwrap();
    drop(fixture.store);
    fixture.store = open().unwrap();
    fixture
        .report(&first, terminal, leased_at + 3, None)
        .unwrap();
    let next = fixture.claim(leased_at + 3).unwrap();
    assert_eq!(next.run_id, old_ids[1]);
    assert_eq!(next.prompt, "next");
    assert!(next.output_schema.is_none());
    assert!(fixture.claim(leased_at + 3).is_none());
    fixture
        .report(&next, response(&next, "succeeded"), leased_at + 4, None)
        .unwrap();
    assert_eq!(fixture.dispatch("leased"), (receipt, run, "succeeded"));
    fixture
        .report(&queued, response(&queued, "succeeded"), leased_at + 5, None)
        .unwrap();
    let queued_next = fixture.claim(leased_at + 5).unwrap();
    assert_eq!(queued_next.run_id, queued_ids[1]);
    fixture
        .report(
            &queued_next,
            response(&queued_next, "succeeded"),
            leased_at + 6,
            None,
        )
        .unwrap();
    assert_eq!(
        fixture.dispatch("queued"),
        (queued_receipt, queued_run, "succeeded")
    );
    assert!(fixture.claim(leased_at + 6).is_none());

    let db = fixture.store.lock().unwrap();
    set_version(&db, VERSION + 1);
    let result = open();
    assert!(
        result
            .err()
            .unwrap()
            .to_string()
            .contains(&format!("database version {}", VERSION + 1))
    );
    assert_eq!(read_version(&db), VERSION + 1);
    set_version(&db, VERSION);
}

#[test]
fn sqlite_sequence_v14_upgrade_preserves_jobs_and_receipts() {
    let root = tempfile::tempdir().unwrap();
    migration(|| Store::open(&root.path().join("migration.db"), BOOTSTRAP));
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_sequence_v14_upgrade_preserves_jobs_and_receipts() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    migration(|| Store::open_postgres(&dsn, BOOTSTRAP));
}

#[test]
fn sqlite_sequence_deadlines_and_terminal_retries() {
    let root = tempfile::tempdir().unwrap();
    let tools = Store::open(&root.path().join("tools.db"), BOOTSTRAP).unwrap();
    execution_leases(tools.clone(), false);
    execution_leases(tools, true);
    deadlines(Store::open(&root.path().join("deadlines.db"), BOOTSTRAP).unwrap());
    successor_and_retry(Store::open(&root.path().join("successor.db"), BOOTSTRAP).unwrap());
    missing_step(Store::open(&root.path().join("incomplete.db"), BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_sequence_deadlines_and_terminal_retries() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    let tools = Store::open_postgres(&dsn, BOOTSTRAP).unwrap();
    execution_leases(tools.clone(), false);
    execution_leases(tools, true);
    deadlines(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
    successor_and_retry(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
    missing_step(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}
