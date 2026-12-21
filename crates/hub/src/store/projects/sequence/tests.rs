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
        self.store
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
                        sequence: Some(Sequence {
                            max_runtime: workflow.into(),
                            steps: vec![
                                StepSpec {
                                    id: "first".into(),
                                    routing: routing.clone(),
                                    prompt: "first".into(),
                                    output_schema: None,
                                    max_runtime: first.into(),
                                    idle_timeout: first_idle.map(str::to_owned),
                                },
                                StepSpec {
                                    id: "next".into(),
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
        assert!(self.claim(now_ms()).is_none()); // Advertise support for the indexed workspace.
        let Outcome::Dispatch { run, .. } = self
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

#[test]
fn sqlite_sequence_deadlines_and_terminal_retries() {
    let root = tempfile::tempdir().unwrap();
    deadlines(Store::open(&root.path().join("deadlines.db"), BOOTSTRAP).unwrap());
    successor_and_retry(Store::open(&root.path().join("successor.db"), BOOTSTRAP).unwrap());
    missing_step(Store::open(&root.path().join("incomplete.db"), BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_sequence_deadlines_and_terminal_retries() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    deadlines(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
    successor_and_retry(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
    missing_step(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}
