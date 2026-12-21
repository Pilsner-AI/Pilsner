//! A worker can delegate completion of one leased step without sharing its own authority.
use super::*;
use crate::project_grants::ProjectGrants;

pub(super) fn claim(
    tx: &Transaction<'_>,
    job: &Job,
    enabled: bool,
) -> Result<Option<ExecutionMcp>> {
    if !enabled {
        tx.execute(
            "UPDATE project_run_steps SET execution_verifier=NULL, execution_deadline_ms=NULL
             WHERE job_id=?1 AND execution_verifier IS NOT NULL",
            params![job.run_id],
        )?;
        return Ok(None);
    }
    let token = token();
    if tx.execute(
        "UPDATE project_run_steps SET execution_verifier=?2,execution_deadline_ms=?3
         WHERE job_id=?1 AND state='active'",
        params![job.run_id, digest(&token).as_slice(), job.deadline_ms],
    )? != 1
    {
        return Err(Fault::Internal);
    }
    Ok(Some(ExecutionMcp {
        path: format!("/agent-executions/{}/mcp", job.run_id),
        token,
    }))
}

struct Execution {
    run: String,
    org: String,
    worker: String,
    schema: Option<Value>,
    completed: bool,
}

fn lookup(
    tx: &Transaction<'_>,
    job: &str,
    auth: &str,
    grants: &ProjectGrants,
    now: i64,
) -> Result<Execution> {
    if auth.len() != 64 || Uuid::parse_str(job).is_err() {
        return Err(Fault::Unauthorized);
    }
    let row = tx
        .query_row(
            "SELECT s.execution_verifier,s.run_id,r.org,s.worker,s.output_schema,s.state,s.binding,
                w.workspaces,s.workspace,
                (s.position=q.position AND s.worker=r.worker AND s.workspace=r.workspace
                 AND r.state IN ('running','leased') AND r.lease_until_ms>?2
                 AND r.deadline_ms>?2 AND q.deadline_ms>?2
                 AND (i.idle_until_ms IS NULL OR i.idle_until_ms>?2))
         FROM project_run_steps s JOIN runs r ON r.id=s.run_id
         JOIN project_run_sequences q ON q.run_id=r.id
         JOIN workers w ON w.id=s.worker AND w.org=r.org AND w.revoked_ms IS NULL
         LEFT JOIN run_idle i ON i.run_id=r.id
         WHERE s.job_id=?1 AND s.execution_verifier IS NOT NULL AND s.execution_deadline_ms>?2",
            params![job, now],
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
                ))
            },
        )
        .optional()?
        .ok_or(Fault::Unauthorized)?;
    let (verifier, run, org, worker, schema, state, binding, workspaces, workspace, live) = row;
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
        schema: schema.as_deref().map(serde_json::from_str).transpose()?,
        completed,
    })
}

impl Store {
    pub(crate) fn execution_schema(
        &self,
        job: &str,
        auth: &str,
        grants: &ProjectGrants,
        now: i64,
    ) -> Result<Option<Value>> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let result = lookup(&tx, job, auth, grants, now).map(|execution| execution.schema);
        // Grant loss is itself a terminal transition, even on a discovery request.
        if matches!(result, Err(Fault::Forbidden)) {
            tx.commit()?;
        }
        result
    }

    pub(crate) fn finish_execution(
        &self,
        job: &str,
        auth: &str,
        output: Option<Value>,
        grants: &ProjectGrants,
        now: i64,
    ) -> Result<()> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let execution = match lookup(&tx, job, auth, grants, now) {
            Err(Fault::Forbidden) => {
                tx.commit()?;
                return Err(Fault::Forbidden);
            }
            result => result?,
        };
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
             WHERE id=?1 AND state IN ('leased','running')",
            params![run, now],
        )? != 1
        {
            return Err(Fault::Internal);
        }
        idle::finish(&tx, &run)?;
        sequence::finish(&tx, &run, &org, &report, grants, now)?;
        audit(&tx, &org, "finish_execution", job, now)?;
        tx.commit()?;
        Ok(())
    }
}
