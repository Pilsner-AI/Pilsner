//! The worker lease is transport liveness. Only an observation of the
//! current agent turn can change its idle deadline.
use super::*;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(crate) struct Observation {
    pub idle: bool,
    pub sequence: i64,
}

pub(super) fn register(tx: &Transaction<'_>, run: &str, spec: &model::RunSpec) -> Result<()> {
    if let Some(timeout) = spec.idle_ms().map_err(Fault::Invalid)? {
        tx.execute(
            "INSERT INTO run_idle(run_id,timeout_ms) VALUES(?1,?2)",
            params![run, timeout],
        )?;
    }
    Ok(())
}

pub(super) fn first_claim(tx: &Transaction<'_>, job: &Job, now: i64) -> Result<()> {
    if let Some(timeout) = job.idle_timeout_ms
        && job.attempt == 1
    {
        let until = now.saturating_add(timeout).min(job.deadline_ms);
        tx.execute(
            "UPDATE run_idle SET idle_until_ms=?1 WHERE run_id=?2",
            params![until, job.run_id],
        )?;
    }
    Ok(())
}

pub(super) fn finish(conn: &Connection, run: &str) -> Result<()> {
    conn.execute("DELETE FROM run_idle WHERE run_id=?1", params![run])?;
    Ok(())
}

// Only visit pending timers after a bulk transition, not on every poll.
pub(super) fn prune(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM run_idle WHERE NOT EXISTS (
            SELECT 1 FROM runs WHERE runs.id=run_idle.run_id
            AND runs.state IN ('queued','leased','running'))",
        [],
    )?;
    Ok(())
}

pub(super) fn observe(
    tx: &Transaction<'_>,
    run: &str,
    observation: Observation,
    now: i64,
    deadline: i64,
) -> Result<()> {
    let (timeout, until, last): (i64, Option<i64>, Option<i64>) = tx
        .query_row(
            "SELECT timeout_ms,idle_until_ms,last_sequence FROM run_idle WHERE run_id=?1",
            params![run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| Fault::Invalid("run does not track idle time".into()))?;
    let next = observation.sequence;
    if next < 0 || last.is_some_and(|previous| next < previous) {
        return Err(Fault::Conflict(
            "agent observation is older than the saved cursor".into(),
        ));
    }
    if last == Some(next) && observation.idle == until.is_some() {
        return Ok(());
    }
    let until = observation
        .idle
        .then(|| now.saturating_add(timeout).min(deadline));
    tx.execute(
        "UPDATE run_idle SET idle_until_ms=?1,last_sequence=?2 WHERE run_id=?3",
        params![until, next, run],
    )?;
    Ok(())
}
