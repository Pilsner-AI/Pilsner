//! A worker can delegate completion of one leased step without sharing its own authority.
use super::*;
use crate::project_grants::ProjectGrants;

#[derive(Clone, Copy)]
pub(crate) enum Scope<'a> {
    Execution(&'a str),
    Session(&'a str),
}

impl Scope<'_> {
    fn id(&self) -> &str {
        match self {
            Self::Execution(id) | Self::Session(id) => id,
        }
    }

    fn session(self) -> bool {
        matches!(self, Self::Session(_))
    }
}

pub(super) fn claim(
    tx: &Transaction<'_>,
    job: &Job,
    enabled: bool,
    session: bool,
) -> Result<Option<ExecutionMcp>> {
    if !enabled {
        tx.execute(
            "UPDATE project_run_steps SET execution_verifier=NULL,execution_deadline_ms=NULL,
             capability_scope=NULL WHERE job_id=?1 AND execution_verifier IS NOT NULL",
            params![job.run_id],
        )?;
        return Ok(None);
    }
    let token = token();
    let scope = if session { "session" } else { "execution" };
    let session_id = session.then(id);
    if tx.execute(
        "UPDATE project_run_steps SET execution_verifier=?2,execution_deadline_ms=?3,
         capability_session_id=COALESCE(capability_session_id,?4),capability_scope=?5
         WHERE job_id=?1 AND state='active'",
        params![
            job.run_id,
            digest(&token).as_slice(),
            job.deadline_ms,
            session_id,
            scope
        ],
    )? != 1
    {
        return Err(Fault::Internal);
    }
    let path = if session {
        let session_id: String = tx.query_row(
            "SELECT capability_session_id FROM project_run_steps WHERE job_id=?1",
            params![job.run_id],
            |row| row.get(0),
        )?;
        format!("/agent-sessions/{session_id}/mcp")
    } else {
        format!("/agent-executions/{}/mcp", job.run_id)
    };
    Ok(Some(ExecutionMcp { path, token }))
}

pub(crate) struct Execution {
    run: String,
    org: String,
    worker: String,
    lease: Option<Vec<u8>>,
    pub(crate) job: String,
    pub(crate) schema: Option<Value>,
    pub(crate) completed: bool,
}

fn lookup(
    tx: &Transaction<'_>,
    scope: Scope<'_>,
    auth: &str,
    grants: &ProjectGrants,
    now: i64,
) -> Result<Execution> {
    if auth.len() != 64 || Uuid::parse_str(scope.id()).is_err() {
        return Err(Fault::Unauthorized);
    }
    let row = tx
        .query_row(
            "SELECT s.execution_verifier,s.run_id,r.org,s.worker,s.output_schema,s.state,s.binding,
                w.workspaces,s.workspace,
                (s.position=q.position AND s.worker=r.worker AND s.workspace=r.workspace
                 AND r.state IN ('running','leased') AND r.lease_until_ms>?2
                 AND r.deadline_ms>?2 AND q.deadline_ms>?2
                 AND (i.idle_until_ms IS NULL OR i.idle_until_ms>?2)),s.job_id,r.lease_verifier
         FROM project_run_steps s JOIN runs r ON r.id=s.run_id
         JOIN project_run_sequences q ON q.run_id=r.id
         JOIN workers w ON w.id=s.worker AND w.org=r.org AND w.revoked_ms IS NULL
         LEFT JOIN run_idle i ON i.run_id=r.id
         WHERE ((?3 AND s.capability_session_id=?1 AND s.capability_scope='session')
                OR (NOT ?3 AND s.job_id=?1 AND COALESCE(s.capability_scope,'execution')='execution'))
               AND s.execution_verifier IS NOT NULL AND s.execution_deadline_ms>?2",
            params![scope.id(), now, scope.session()],
            |r| {
                Ok((
                    r.get::<Vec<u8>>(0)?,
                    r.get::<String>(1)?,
                    r.get::<String>(2)?,
                    r.get::<String>(3)?,
                    r.get::<Option<String>>(4)?,
                    r.get::<String>(5)?,
                    r.get::<String>(6)?,
                    r.get::<String>(7)?,
                    r.get::<String>(8)?,
                    r.get::<Option<bool>>(9)?,
                    r.get::<String>(10)?,
                    r.get::<Option<Vec<u8>>>(11)?,
                ))
            },
        )
        .optional()?
        .ok_or(Fault::Unauthorized)?;
    let (
        verifier,
        run,
        org,
        worker,
        schema,
        state,
        binding,
        workspaces,
        workspace,
        live,
        job,
        lease,
    ) = row;
    if !verify(&verifier, auth) {
        return Err(Fault::Unauthorized);
    }
    let completed = state == "succeeded";
    if !completed && (state != "active" || live != Some(true)) {
        return Err(Fault::Conflict("execution is no longer active".into()));
    }
    let authorized = serde_json::from_str::<BTreeSet<String>>(&workspaces)?.contains(&workspace)
        && serde_json::from_str::<projects::Binding>(&binding)?.permits(grants, &org);
    if !authorized {
        if !completed {
            interrupt_project(tx, &org, &run, now)?;
        }
        return Err(Fault::Forbidden);
    }
    Ok(Execution {
        run,
        org,
        worker,
        job,
        lease,
        schema: schema.as_deref().map(serde_json::from_str).transpose()?,
        completed,
    })
}

impl Store {
    pub(crate) fn execution_capability(
        &self,
        scope: Scope<'_>,
        auth: &str,
        grants: &ProjectGrants,
        now: i64,
    ) -> Result<Execution> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let result = lookup(&tx, scope, auth, grants, now);
        // Grant loss is itself a terminal transition, even on a discovery request.
        if matches!(result, Err(Fault::Forbidden)) {
            tx.commit()?;
        }
        result
    }

    pub(crate) fn finish_execution(
        &self,
        scope: Scope<'_>,
        job: &str,
        auth: &str,
        output: Option<Value>,
        grants: &ProjectGrants,
        now: i64,
    ) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let execution = match lookup(&tx, scope, auth, grants, now) {
            Err(Fault::Forbidden) => {
                tx.commit()?;
                return Err(Fault::Forbidden);
            }
            result => result?,
        };
        if job != execution.job {
            return Err(Fault::Conflict(
                "execution is not bound to this session".into(),
            ));
        }
        match (&execution.schema, &output) {
            (Some(schema), Some(value)) if crate::step_output::accepts(schema, value) => {}
            (None, None) => {}
            _ => return Err(Fault::Invalid("invalid execution output".into())),
        }
        // Reuse ordinary sequence receipts. The capability and worker lease have
        // separate random secrets, so the two completion paths cannot impersonate each other.
        let report = Report {
            lease_token: auth.to_owned(),
            status: "succeeded".into(),
            output,
            agent_id: None,
            session_available: false,
        };
        let Execution {
            run,
            org,
            worker,
            completed,
            lease,
            ..
        } = execution;
        match sequence::report_target(&tx, &org, &worker, job, &report)? {
            sequence::Target::Replay if completed => return Ok(()),
            sequence::Target::Active(parent) if parent == run && !completed => (),
            _ => return Err(Fault::Conflict("execution is no longer available".into())),
        }
        if tx.execute(
            "UPDATE runs SET state='succeeded',details=NULL,status_changed_ms=?2,
             session_available=FALSE,lease_verifier=NULL,lease_until_ms=NULL
             WHERE id=?1 AND state IN ('leased','running') AND lease_verifier=?3
             AND lease_until_ms>?2 AND deadline_ms>?2",
            params![run, now, lease.as_deref().ok_or(Fault::Internal)?],
        )? != 1
        {
            return Err(Fault::Conflict("execution lease changed".into()));
        }
        idle::finish(&tx, &run)?;
        sequence::finish(&tx, &run, &org, &report, grants, now)?;
        audit(&tx, &org, "finish_execution", job, now)?;
        tx.commit()?;
        Ok(())
    }
}
