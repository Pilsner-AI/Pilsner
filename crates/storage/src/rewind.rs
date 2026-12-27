//! An external thread change is never repeated because its reply was lost.
use super::*;
use serde_json::json;

#[derive(Clone, Debug)]
pub struct Rewind {
    pub agent: String,
    pub key: String,
    pub source: String,
    pub before: u32,
    pub remove: u32,
    pub target: i64,
}

pub enum RewindOutcome<'a> {
    Confirmed {
        session: &'a str,
        before: u32,
        after: u32,
    },
    ConfirmedEmptyPi,
    ConfirmedEmptyClaude,
    Rejected,
    Unknown,
    KeepSource,
}

/// Legacy client epoch suffix for the supplied number of committed retirements.
pub fn retirement_suffix(count: u64) -> String {
    if count == 0 {
        String::new()
    } else {
        format!(".r{count}")
    }
}

pub(super) fn retirement_count_in(
    db: &Connection,
    agent: &str,
    through: Option<i64>,
) -> Result<u64> {
    // Confirmation, its timeline marker, and retirement commit together.
    // The receipt's primary key narrows the count to this agent without scanning history.
    let count: i64 = db
        .prepare_cached(
            "SELECT count(*) FROM rewinds
             WHERE agent_id=?1 AND status='confirmed' AND marker<=?2",
        )?
        .query_row(params![agent, through.unwrap_or(i64::MAX)], |row| {
            row.get(0)
        })?;
    Ok(u64::try_from(count)?)
}

impl Store {
    /// Count committed retirements up to and including the supplied sequence.
    pub fn retirement_count(&self, agent: &str, through: Option<i64>) -> Result<u64> {
        retirement_count_in(&self.0, agent, through)
    }

    /// A matching confirmed receipt needs no further provider work.
    pub fn reserve_rewind(
        &mut self,
        agent: &str,
        key: &str,
        target: i64,
    ) -> Result<Option<Rewind>> {
        self.reserve_provider_rewind(agent, key, target, "codex")
    }

    pub fn reserve_opencode_rewind(
        &mut self,
        agent: &str,
        key: &str,
        target: i64,
    ) -> Result<Option<Rewind>> {
        self.reserve_provider_rewind(agent, key, target, "opencode")
    }

    pub fn reserve_pi_rewind(
        &mut self,
        agent: &str,
        key: &str,
        target: i64,
    ) -> Result<Option<Rewind>> {
        self.reserve_provider_rewind(agent, key, target, "pi")
    }

    pub fn reserve_claude_rewind(
        &mut self,
        agent: &str,
        key: &str,
        target: i64,
    ) -> Result<Option<Rewind>> {
        self.reserve_provider_rewind(agent, key, target, "claude")
    }

    pub fn claude_rewind_prompts(&self, op: &Rewind) -> Result<Vec<String>> {
        self.provider_rewind_prompts(op, "claude", true)
    }

    fn reserve_provider_rewind(
        &mut self,
        agent: &str,
        key: &str,
        target: i64,
        provider: &str,
    ) -> Result<Option<Rewind>> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let operation = Self::reserve_rewind_in(&tx, agent, key, target, provider)?;
        tx.commit()?;
        Ok(operation)
    }

    pub fn opencode_rewind_prompts(&self, op: &Rewind) -> Result<Vec<String>> {
        self.provider_rewind_prompts(op, "opencode", true)
    }

    pub fn pi_rewind_prompts(&self, op: &Rewind) -> Result<Vec<String>> {
        self.provider_rewind_prompts(op, "pi", false)
    }

    fn provider_rewind_prompts(
        &self,
        op: &Rewind,
        provider: &str,
        exclusive_checkout: bool,
    ) -> Result<Vec<String>> {
        ensure!(
            op.before <= 256,
            "Provider rewind history exceeds the verification limit"
        );
        let head: i64 = self.0.query_row(
            "SELECT r.head FROM rewinds r JOIN agents a ON a.id=r.agent_id
             JOIN workspaces w ON w.id=a.workspace_id
             WHERE r.agent_id=?1 AND r.request_key=?2 AND r.target=?3 AND r.status IN ('pending','unknown')
               AND a.provider=?5 AND a.session_id=r.original_session AND r.original_session=?4
               AND (NOT ?6 OR NOT EXISTS (
                   SELECT 1 FROM agents other JOIN workspaces ow ON ow.id=other.workspace_id
                   WHERE other.id<>a.id AND ow.cwd=w.cwd AND (other.status IN ('running','initializing')
                     OR EXISTS(SELECT 1 FROM rewinds pending WHERE pending.agent_id=other.id
                               AND pending.status IN ('pending','unknown')))
               ))
               AND r.head=(SELECT max(seq) FROM timeline WHERE agent_id=a.id)",
            params![op.agent,op.key,op.target,op.source,provider,exclusive_checkout], |row| row.get(0),
        ).context("Provider rewind needs an unchanged timeline and no other active agent in the checkout")?;
        let segment = crate::provider_switch::active_segment(&self.0, &op.agent)?;
        let mut query = self.0.prepare_cached(
            "SELECT seq, json_extract(data,'$.text') FROM timeline
             WHERE agent_id=?1 AND seq>?2 AND seq<=?3 AND retired_by IS NULL
               AND kind='user_message' AND json_extract(data,'$.steered') IS NOT 1 ORDER BY seq LIMIT 257",
        )?;
        let mut rows = query.query(params![op.agent, segment, head])?;
        let mut prompts = Vec::new();
        let mut bytes = 0usize;
        let mut found = false;
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            let prompt: String = row.get(1)?;
            bytes = bytes.saturating_add(prompt.len());
            ensure!(
                bytes <= 2 * 1024 * 1024 && prompts.len() < op.before as usize,
                "Provider rewind history exceeds the verification limit"
            );
            if seq == op.target {
                found = true;
                ensure!(
                    prompts.len() == (op.before - op.remove) as usize,
                    "Provider prompt boundary changed"
                );
            }
            prompts.push(prompt);
        }
        ensure!(
            found && prompts.len() == op.before as usize,
            "Provider prompt history changed"
        );
        Ok(prompts)
    }

    /// The Mock provider never edits a file. Validate the same active prompt
    /// boundary as a conversation rewind, then discard the tentative receipt.
    pub fn check_mock_file_target(
        &mut self,
        agent: &str,
        key: &str,
        target: i64,
        provider: &str,
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            Self::reserve_rewind_in(&tx, agent, key, target, provider)?.is_some(),
            "request already used for a conversation rewind"
        );
        tx.rollback()?;
        Ok(())
    }

    /// The synthetic provider has no external state to confirm. Commit the
    /// receipt and retirement atomically, so a restart cannot leave a pending fork.
    pub fn rewind_mock(
        &mut self,
        agent: &str,
        key: &str,
        target: i64,
        provider: &str,
    ) -> Result<Option<Event>> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let marker = if let Some(op) = Self::reserve_rewind_in(&tx, agent, key, target, provider)? {
            let session: String = tx.query_row(
                "SELECT 'mock-rewind-' || lower(hex(randomblob(16)))",
                [],
                |r| r.get(0),
            )?;
            Self::finish_rewind_in(
                &tx,
                &op,
                RewindOutcome::Confirmed {
                    session: &session,
                    before: op.before,
                    after: op.before - op.remove,
                },
            )?
        } else {
            None
        };
        tx.commit()?;
        Ok(marker)
    }

    fn reserve_rewind_in(
        tx: &Transaction<'_>,
        agent: &str,
        key: &str,
        target: i64,
        provider: &str,
    ) -> Result<Option<Rewind>> {
        ensure!(
            !key.is_empty() && key.len() <= 256 && target > 0,
            "invalid rewind request"
        );
        if let Some((saved, status)) = tx
            .query_row(
                "SELECT target,status FROM rewinds WHERE agent_id=?1 AND request_key=?2",
                params![agent, key],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
        {
            ensure!(
                saved == target,
                "rewind request already used for another prompt"
            );
            ensure!(
                status == "confirmed",
                "previous rewind was {status}; no change repeated"
            );
            return Ok(None);
        }
        let source:String=tx.query_row("SELECT a.session_id FROM agents a JOIN workspaces w ON w.id=a.workspace_id
            WHERE a.id=?1 AND a.status='idle' AND a.provider=?2 AND a.archived=0 AND w.archived=0
            AND a.session_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM queue WHERE agent_id=a.id AND dispatch!='imported')
            AND NOT EXISTS(SELECT 1 FROM rewinds WHERE agent_id=a.id AND status IN ('pending','unknown'))",
            params![agent,provider],|r|r.get(0)).context("rewind needs an idle agent, a session and an empty queue without an unresolved rewind")?;
        let segment = crate::provider_switch::active_segment(tx, agent)?;
        ensure!(
            target > segment,
            "prompt belongs to an earlier provider segment"
        );
        let (head,before,remove,completed,found):(i64,u32,u32,u32,bool)=tx.query_row(
            "SELECT coalesce(max(seq),0),count(*) FILTER(WHERE kind='user_message' AND json_extract(data,'$.steered') IS NOT 1),
             count(*) FILTER(WHERE kind='user_message' AND json_extract(data,'$.steered') IS NOT 1 AND seq>=?2),
             count(*) FILTER(WHERE kind='completed'),
             count(*) FILTER(WHERE kind='user_message' AND json_extract(data,'$.steered') IS NOT 1 AND seq=?2)>0
             FROM timeline WHERE agent_id=?1 AND retired_by IS NULL AND seq>?3",params![agent,target,segment],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
        ensure!(found, "prompt is not an active turn boundary");
        ensure!(
            before == completed,
            "rewind requires unambiguous completed turn history"
        );
        tx.execute("INSERT INTO rewinds(agent_id,request_key,target,head,original_session,turns_before,turns_removed,status)
            VALUES(?1,?2,?3,?4,?5,?6,?7,'pending')",params![agent,key,target,head,source,before,remove])?;
        Ok(Some(Rewind {
            agent: agent.into(),
            key: key.into(),
            source,
            before,
            remove,
            target,
        }))
    }
    pub fn uncertain_rewind(&self, agent: &str) -> Result<Option<Rewind>> {
        Ok(self.0.query_row("SELECT request_key,original_session,turns_before,turns_removed,target FROM rewinds WHERE agent_id=?1 AND status='unknown'",[agent],
            |r|Ok(Rewind{agent:agent.into(),key:r.get(0)?,source:r.get(1)?,before:r.get(2)?,remove:r.get(3)?,target:r.get(4)?})).optional()?)
    }
    pub fn finish_rewind(
        &mut self,
        op: &Rewind,
        outcome: RewindOutcome<'_>,
    ) -> Result<Option<Event>> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let marker = Self::finish_rewind_in(&tx, op, outcome)?;
        tx.commit()?;
        Ok(marker)
    }

    fn finish_rewind_in(
        tx: &Transaction<'_>,
        op: &Rewind,
        outcome: RewindOutcome<'_>,
    ) -> Result<Option<Event>> {
        let source_state = if matches!(outcome, RewindOutcome::KeepSource) {
            "unknown"
        } else {
            "pending"
        };
        let head: i64 = tx
            .query_row(
                "SELECT r.head FROM rewinds r JOIN agents a ON a.id=r.agent_id
            WHERE a.id=?1 AND r.request_key=?2 AND r.status=?3 AND a.session_id=r.original_session
              AND r.original_session=?4 AND r.turns_before=?5 AND r.turns_removed=?6 AND r.target=?7
              AND r.head=(SELECT max(seq) FROM timeline WHERE agent_id=a.id)",
                params![
                    op.agent,
                    op.key,
                    source_state,
                    op.source,
                    op.before,
                    op.remove,
                    op.target
                ],
                |r| r.get(0),
            )
            .context("rewind receipt or timeline no longer current")?;
        let mut marker = None;
        let mut replacement = None;
        let status = match outcome {
            RewindOutcome::Confirmed { .. }
            | RewindOutcome::ConfirmedEmptyPi
            | RewindOutcome::ConfirmedEmptyClaude => {
                let session = match outcome {
                    RewindOutcome::Confirmed {
                        session,
                        before,
                        after,
                    } => {
                        ensure!(
                            !session.is_empty()
                                && session != op.source
                                && before == op.before
                                && before.checked_sub(op.remove) == Some(after),
                            "unexpected provider rewind evidence"
                        );
                        Some(session)
                    }
                    RewindOutcome::ConfirmedEmptyPi | RewindOutcome::ConfirmedEmptyClaude => {
                        let provider: String = tx.query_row(
                            "SELECT provider FROM agents WHERE id=?1",
                            [&op.agent],
                            |row| row.get(0),
                        )?;
                        ensure!(
                            provider
                                == if matches!(outcome, RewindOutcome::ConfirmedEmptyPi) {
                                    "pi"
                                } else {
                                    "claude"
                                }
                                && op.before == op.remove,
                            "invalid empty provider fork"
                        );
                        None
                    }
                    _ => unreachable!(),
                };
                let segment = crate::provider_switch::active_segment(tx, &op.agent)?;
                ensure!(
                    op.target > segment,
                    "rewind crosses a provider segment boundary"
                );
                let event =
                    turns::append(tx, &op.agent, "rewind", &json!({"retireFromSeq":op.target}))?;
                ensure!(event.seq == head + 1, "rewind lost its timeline boundary");
                tx.execute("UPDATE timeline SET retired_by=?1 WHERE agent_id=?2 AND seq>=?3 AND seq<?1 AND retired_by IS NULL AND kind!='rewind'",params![event.seq,op.agent,op.target])?;
                tx.execute(
                    "UPDATE agents SET session_id=?1, last_usage=(
                        SELECT json_extract(data,'$.usage') FROM timeline
                        WHERE agent_id=?2 AND kind='usage_updated' AND retired_by IS NULL AND seq>?3
                        ORDER BY seq DESC LIMIT 1
                    ) WHERE id=?2",
                    params![session, op.agent, segment],
                )?;
                marker = Some(event);
                replacement = session;
                "confirmed"
            }
            RewindOutcome::Rejected => "rejected",
            RewindOutcome::Unknown => "unknown",
            RewindOutcome::KeepSource => "abandoned",
        };
        tx.execute("UPDATE rewinds SET status=?1,replacement_session=?2,marker=?3 WHERE agent_id=?4 AND request_key=?5",
            params![status,replacement,marker.as_ref().map(|e|e.seq),op.agent,op.key])?;
        Ok(marker)
    }
}
