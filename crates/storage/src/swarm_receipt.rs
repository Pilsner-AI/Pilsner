//! Correlate a retry with the same operator, scope and immutable operation.
use super::{
    Store,
    swarm::{artifact_row, evaluation_row},
};
use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

// Old attempt-wide records have no evaluationId and confer no authority.
// Materialize this run's audit events once for the entire evidence query.
pub(crate) const EVALUATION_OVERRIDES: &str = "
    WITH overrides(attempt_id,evaluation_id) AS MATERIALIZED (
        SELECT DISTINCT json_extract(detail_json,'$.attemptId'),
                        json_extract(detail_json,'$.evaluationId')
        FROM swarm_audit
        WHERE swarm_id=(SELECT swarm_id FROM swarm_runs WHERE id=?1)
          AND run_id=?1 AND action='evaluation.override'
          AND json_type(detail_json,'$.evaluationId')='text'
    )";

impl Store {
    pub fn swarm_evidence(&self, run: &str) -> Result<(Vec<Value>, Vec<Value>)> {
        let mut artifacts = self.0.prepare_cached(
            "SELECT id,run_id,node_id,kind,title,digest,provenance,created_at,content,attempt_id
             FROM swarm_artifacts WHERE run_id=?1 ORDER BY created_at,id",
        )?;
        let artifacts = artifacts
            .query_map([run], |r| {
                Ok((artifact_row(r)?, r.get::<_, Option<String>>(9)?))
            })?
            .map(|row| -> Result<_> {
                let (artifact, attempt) = row?;
                let mut value = serde_json::to_value(artifact)?;
                value["attemptId"] = serde_json::to_value(attempt)?;
                Ok(value)
            })
            .collect::<Result<_>>()?;
        let mut evaluations = self.0.prepare_cached(&format!(
            "{EVALUATION_OVERRIDES}
             SELECT e.id,e.run_id,e.node_id,e.rubric,e.score,e.passed,e.blocking,e.reason,e.created_at,
                    e.attempt_id,o.evaluation_id IS NOT NULL AND e.blocking=1 AND e.passed=0
             FROM swarm_evaluations e
             LEFT JOIN overrides o ON o.attempt_id=e.attempt_id AND o.evaluation_id=e.id
             WHERE e.run_id=?1 ORDER BY e.created_at,e.id",
        ))?;
        let evaluations = evaluations
            .query_map([run], |r| {
                Ok((
                    evaluation_row(r)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, bool>(10)?,
                ))
            })?
            .map(|row| -> Result<_> {
                let (evaluation, attempt, overridden) = row?;
                let mut value = serde_json::to_value(evaluation)?;
                value["attemptId"] = serde_json::to_value(attempt)?;
                value["overridden"] = Value::Bool(overridden);
                Ok(value)
            })
            .collect::<Result<_>>()?;
        Ok((artifacts, evaluations))
    }

    pub fn swarm_command_reply(
        &self,
        swarm: &str,
        actor: &str,
        key: &str,
        request: &Value,
    ) -> Result<Option<Value>> {
        let stored: Option<(String, String)> = self.0.query_row(
            "SELECT digest,response FROM swarm_command_receipts WHERE swarm_id=?1 AND actor=?2 AND key=?3",
            params![swarm, actor, key], |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional()?;
        let Some((digest, reply)) = stored else {
            return Ok(None);
        };
        ensure!(
            digest == command_digest(request)?,
            "swarm receipt belongs to a different action"
        );
        Ok(Some(serde_json::from_str(&reply)?))
    }

    pub fn save_swarm_command_reply(
        &mut self,
        swarm: &str,
        actor: &str,
        key: &str,
        request: &Value,
        reply: &Value,
    ) -> Result<()> {
        self.0.execute(
            "INSERT INTO swarm_command_receipts(swarm_id,actor,key,digest,response) VALUES (?1,?2,?3,?4,?5)",
            params![swarm,actor,key,command_digest(request)?,serde_json::to_string(reply)?],
        )?;
        Ok(())
    }
}

fn command_digest(request: &Value) -> Result<String> {
    let mut body = request.clone();
    // A reconnect can issue a new transport correlation ID for the same action.
    if let Some(fields) = body.as_object_mut() {
        fields.remove("requestId");
        // Authentication is rechecked on every request; a one-use approval
        // must never be part of the durable identity of the action.
        fields.remove("approval");
    }
    Ok(base16ct::lower::encode_string(&Sha256::digest(
        serde_json::to_vec(&body)?,
    )))
}
