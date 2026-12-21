//! Durable graphical creation receipts. The request body is used only for its digest.
use super::*;

pub enum CreationClaim {
    Accepted,
    Existing(Value),
    Conflict,
}

fn identity(snapshot: &Value) -> Result<(&str, &str)> {
    let kind = snapshot["kind"].as_str().context("invalid creation kind")?;
    let key = snapshot["idempotencyKey"]
        .as_str()
        .context("invalid creation key")?;
    ensure!(
        matches!(kind, "workspace" | "agent") && !key.is_empty() && key.len() <= 512,
        "invalid creation identity"
    );
    Ok((kind, key))
}

fn encode(snapshot: &Value) -> Result<String> {
    let body = serde_json::to_string(snapshot)?;
    ensure!(body.len() <= 1024 * 1024, "creation projection too large");
    Ok(body)
}

impl Store {
    pub fn claim_creation(&mut self, digest: &[u8; 32], snapshot: &Value) -> Result<CreationClaim> {
        let (kind, key) = identity(snapshot)?;
        ensure!(
            snapshot["phase"] == "accepted" && snapshot["revision"] == 0,
            "incorrect initial creation state"
        );
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some((prior, result)) = tx
            .query_row(
                "SELECT digest, snapshot FROM wire_creations WHERE kind=?1 AND key=?2",
                params![kind, key],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        {
            return Ok(if prior == digest {
                CreationClaim::Existing(serde_json::from_str(&result)?)
            } else {
                CreationClaim::Conflict
            });
        }
        tx.execute(
            "INSERT INTO wire_creations(kind,key,digest,snapshot,stage) VALUES(?1,?2,?3,?4,?1)",
            params![kind, key, digest, encode(snapshot)?],
        )?;
        tx.commit()?;
        Ok(CreationClaim::Accepted)
    }

    pub fn creation_snapshot(&self, kind: &str, key: &str) -> Result<Option<Value>> {
        let snapshot = self
            .0
            .query_row(
                "SELECT snapshot FROM wire_creations WHERE kind=?1 AND key=?2",
                params![kind, key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        snapshot
            .map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }
    pub fn advance_creation(&mut self, next: &Value, stage: Option<&str>) -> Result<()> {
        let (kind, key) = identity(next)?;
        let phase = next["phase"].as_str().context("missing phase")?;
        let revision = next["revision"].as_i64().context("missing revision")?;
        ensure!(
            stage.is_none() == matches!(phase, "failed" | "completed"),
            "invalid creation stage"
        );
        let count = self.0.execute(
            "UPDATE wire_creations SET snapshot=?3,stage=?4 WHERE kind=?1 AND key=?2
             AND stage IS NOT NULL AND json_extract(snapshot,'$.revision')=?5 - 1
             AND (json_type(?3,'$.workspace') IS NULL OR EXISTS (
                 SELECT 1 FROM workspaces WHERE id=json_extract(?3,'$.workspaceId')
                 AND id=json_extract(?3,'$.workspace.id')))
             AND (json_type(?3,'$.agent') IS NULL OR EXISTS (
                 SELECT 1 FROM agents WHERE id=json_extract(?3,'$.agentId')
                 AND id=json_extract(?3,'$.agent.id') AND workspace_id=json_extract(?3,'$.workspaceId')))
             AND CASE ?6
                WHEN 'workspace_ready' THEN json_extract(snapshot,'$.phase')='accepted' AND kind='workspace'
                WHEN 'agent_ready' THEN json_extract(snapshot,'$.phase') IN ('accepted','workspace_ready')
                WHEN 'prompt_started' THEN json_extract(snapshot,'$.phase')='agent_ready'
                WHEN 'completed' THEN json_extract(snapshot,'$.phase') IN ('workspace_ready','agent_ready','prompt_started')
                WHEN 'failed' THEN 1 ELSE 0 END",
            params![kind,key,encode(next)?,stage,revision,phase])?;
        ensure!(count == 1, "stale creation transition");
        Ok(())
    }

    /// A cancelled task may have already enqueued its previous transition.
    /// Fail the last persisted revision, never a stale in-memory projection.
    pub fn fail_creation(
        &mut self,
        kind: &str,
        key: &str,
        error: &str,
        unknown: bool,
    ) -> Result<Value> {
        self.0.execute(
            "UPDATE wire_creations SET snapshot=json_set(snapshot,
                '$.revision',json_extract(snapshot,'$.revision')+1,
                '$.phase','failed','$.error',?3,'$.failedStage',stage,
                '$.outcomeUnknown',json(?4)),stage=NULL
             WHERE kind=?1 AND key=?2 AND stage IS NOT NULL",
            params![kind, key, error, if unknown { "true" } else { "false" }],
        )?;
        self.creation_snapshot(kind, key)?
            .context("missing creation receipt")
    }

    pub fn creation_prompt_held(&self, agent: &str, message: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT 1 FROM queue WHERE id=?1 AND agent_id=?2 AND dispatch='pending' AND held=1",
            )?
            .exists(params![message, agent])?)
    }

    /// Run exactly once at host startup under its lock. Do not repeat ambiguous external work.
    pub fn recover_creations(&mut self) -> Result<usize> {
        Ok(self.0.execute(
            "UPDATE wire_creations SET snapshot=json_set(snapshot,
                '$.revision',json_extract(snapshot,'$.revision')+1,
                '$.phase','failed','$.error',kind || '_request_outcome_unknown',
                '$.failedStage',stage,'$.outcomeUnknown',json('true')),stage=NULL
              WHERE stage IS NOT NULL",
            [],
        )?)
    }
}
