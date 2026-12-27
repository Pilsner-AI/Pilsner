//! Recovery evidence lives beside the original turn and never grants authority itself.
use super::*;
use serde_json::json;

#[derive(Debug, Clone)]
pub struct StartupCandidate {
    pub agent: Agent,
    pub marker: i64,
    pub fingerprint: String,
}

impl Store {
    pub fn record_startup_recovery(
        &mut self,
        agent: &str,
        turn: &str,
        generation: &str,
        fingerprint: &str,
        cancelled_seq: i64,
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        let eligible = tx.query_row(
            "SELECT EXISTS (
               SELECT 1 FROM agents a JOIN workspaces w ON w.id=a.workspace_id
               JOIN timeline done ON done.agent_id=a.id AND done.seq=?3
               WHERE a.id=?1 AND a.status='idle' AND a.session_id IS NOT NULL
                 AND a.parent_id IS NULL AND a.background=0 AND a.internal=0
                 AND a.archived=0 AND w.archived=0 AND w.background=0
                 AND done.kind='cancelled' AND json_extract(done.data,'$.turnId')=?2
                 AND done.seq=(SELECT max(seq) FROM timeline WHERE agent_id=?1)
                 AND NOT EXISTS(SELECT 1 FROM queue WHERE agent_id=?1)
                 AND NOT EXISTS(SELECT 1 FROM imports)
                 AND NOT EXISTS(SELECT 1 FROM operations WHERE resource_id=?1 AND kind='codex_import')
                 AND NOT EXISTS(SELECT 1 FROM rewinds WHERE agent_id=?1 AND status IN ('pending','unknown'))
                 AND EXISTS (
                   SELECT 1 FROM timeline begin WHERE begin.agent_id=?1
                     AND begin.kind='user_message' AND begin.retired_by IS NULL
                     AND json_extract(begin.data,'$.turnId')=?2
                     AND EXISTS(SELECT 1 FROM timeline proof WHERE proof.agent_id=?1 AND proof.seq>begin.seq
                        AND proof.seq<done.seq AND proof.kind='text_delta'
                        AND json_extract(proof.data,'$.turnId')=?2)
                     AND NOT EXISTS(SELECT 1 FROM timeline activity WHERE activity.agent_id=?1
                        AND activity.seq>begin.seq AND activity.seq<done.seq
                        AND NOT (activity.kind IN ('turn_started','session_started','text_delta','reasoning_delta','usage_updated')
                          OR (activity.kind='native' AND json_extract(activity.data,'$.kind')='turn/started')
                          OR (activity.kind='native' AND activity.seq=done.seq-1
                              AND json_extract(activity.data,'$.kind')='turn/completed'
                              AND json_extract(activity.data,'$.turnId')=?2
                              AND json_extract(activity.data,'$.payload.params.turn.status')
                                  IN ('interrupted','cancelled','canceled'))))
                 )
             )", params![agent, turn, cancelled_seq], |row| row.get::<_, bool>(0))?;
        if eligible {
            let session: String =
                tx.query_row("SELECT session_id FROM agents WHERE id=?1", [agent], |r| {
                    r.get(0)
                })?;
            super::turns::append(
                &tx,
                agent,
                "startup_recovery_ready",
                &json!({
                    "turnId":turn,"generation":generation,"fingerprint":fingerprint,"sessionId":session,
                }),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn startup_candidates(
        &self,
        generation: &str,
        workspaces: &[String],
    ) -> Result<Vec<StartupCandidate>> {
        if workspaces.is_empty() {
            return Ok(Vec::new());
        }
        let entries = self.0.prepare(
            "SELECT a.id,t.seq,json_extract(t.data,'$.fingerprint')
             FROM agents a JOIN workspaces w ON w.id=a.workspace_id
             JOIN timeline t ON t.agent_id=a.id AND t.seq=(SELECT max(seq) FROM timeline WHERE agent_id=a.id)
             WHERE t.kind='startup_recovery_ready' AND t.retired_by IS NULL
               AND json_extract(t.data,'$.generation')=?1 AND json_extract(t.data,'$.sessionId')=a.session_id
               AND a.status='idle' AND a.parent_id IS NULL AND a.archived=0 AND a.internal=0 AND a.background=0
               AND w.archived=0 AND w.background=0 AND w.id IN (SELECT value FROM json_each(?2))
               AND NOT EXISTS(SELECT 1 FROM queue q WHERE q.agent_id=a.id)
               AND NOT EXISTS(SELECT 1 FROM imports)
               AND NOT EXISTS(SELECT 1 FROM operations WHERE resource_id=a.id AND kind='codex_import')
               AND NOT EXISTS(SELECT 1 FROM rewinds WHERE agent_id=a.id AND status IN ('pending','unknown'))
             LIMIT 32")?
            .query_map(params![generation, serde_json::to_string(workspaces)?], |row| {
                Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
        entries
            .into_iter()
            .map(|(id, marker, fingerprint)| {
                Ok(StartupCandidate {
                    agent: self.agent(&id)?,
                    marker,
                    fingerprint,
                })
            })
            .collect()
    }

    /// A stale or already consumed marker admits nothing, even if called a second time.
    pub fn consume_startup_candidate(
        &mut self,
        candidate: &StartupCandidate,
        prompt: &str,
    ) -> Result<Option<String>> {
        let agent = &candidate.agent;
        let tx = self.0.transaction()?;
        let valid = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM agents a JOIN workspaces w ON w.id=a.workspace_id
             JOIN timeline t ON t.agent_id=a.id AND t.seq=?2
             WHERE a.id=?1 AND a.status='idle' AND a.archived=0 AND a.internal=0 AND a.background=0
               AND a.parent_id IS NULL AND w.archived=0 AND w.background=0
               AND a.workspace_id=?3 AND a.provider=?4 AND a.session_id=?5
               AND t.kind='startup_recovery_ready' AND t.retired_by IS NULL
               AND t.seq=(SELECT max(seq) FROM timeline WHERE agent_id=?1)
               AND NOT EXISTS(SELECT 1 FROM queue WHERE agent_id=?1))",
            params![
                agent.id,
                candidate.marker,
                agent.workspace_id,
                agent.provider,
                agent.session_id
            ],
            |row| row.get::<_, bool>(0),
        )?;
        if !valid {
            return Ok(None);
        }
        let id = pilsner_domain::id("restart");
        super::turns::append(
            &tx,
            &agent.id,
            "startup_recovery_consumed",
            &json!({"marker":candidate.marker}),
        )?;
        PromptParts::default().insert(&tx, &id, &agent.id, prompt, None)?;
        tx.execute(
            "UPDATE agents SET status='initializing' WHERE id=?1",
            [&agent.id],
        )?;
        tx.commit()?;
        Ok(Some(id))
    }
}
