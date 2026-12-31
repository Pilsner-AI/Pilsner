use super::*;
use hmac::{Hmac, KeyInit, Mac};
pub(crate) const MISSING_FINISH: &str = "Call finish_execution before reporting success";

pub(super) struct OutputPolicy<'a> {
    rule: model::ReplyRule,
    target: Option<&'a ReplyTarget>,
    implicit: bool,
}

pub(super) fn prepare<'a>(
    trigger: &Trigger,
    target: Option<&'a ReplyTarget>,
) -> std::result::Result<Option<OutputPolicy<'a>>, String> {
    if trigger.run.fixed_schedule() {
        return Ok(None);
    }
    let unlimited = model::ReplyRule {
        max: None,
        required: false,
    };
    if trigger.run.outputs.is_empty() {
        let target = target.filter(|_| !trigger.run.reply);
        let has_tools = !trigger.run.tools.is_empty();
        return Ok((target.is_some() || has_tools).then_some(OutputPolicy {
            rule: unlimited,
            target,
            implicit: !has_tools,
        }));
    }
    let service = target.map(ReplyTarget::service);
    // Undeclared event-native replies are optional and have no authored limit.
    let mut selected = unlimited;
    for (capability, rule) in &trigger.run.outputs {
        if service == Some(capability.service()) {
            selected = *rule;
        } else if rule.required {
            return Err(format!(
                "Required {} reply has no destination for this event",
                capability.service().as_str()
            ));
        }
    }
    Ok(Some(OutputPolicy {
        rule: selected,
        target,
        implicit: false,
    }))
}

pub(super) fn register(
    tx: &Transaction<'_>,
    run: &str,
    connection: &str,
    OutputPolicy {
        rule,
        target,
        implicit,
    }: OutputPolicy<'_>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO trigger_outputs(run_id,connection,service,target,maximum,required)
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            run,
            connection,
            target.map(|t| t.service().as_str()),
            target.map(serde_json::to_string).transpose()?,
            rule.max.map(i64::from),
            rule.required
        ],
    )?;
    if implicit {
        tx.execute(
            "INSERT INTO trigger_implicit_replies(run_id) VALUES(?1)",
            params![run],
        )?;
    }
    Ok(())
}

fn token(key: &[u8], root: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("Hub key");
    mac.update(b"pilsner/trigger-output/v1\0");
    mac.update(root.as_bytes());
    base16ct::lower::encode_string(&mac.finalize().into_bytes())
}

pub(super) fn claim(
    tx: &Transaction<'_>,
    key: &[u8],
    job: &Job,
    predecessor: Option<&str>,
    implicit_replies: bool,
) -> Result<Option<ExecutionMcp>> {
    if !implicit_replies
        && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM trigger_implicit_replies WHERE run_id=?1)",
            params![job.run_id],
            |row| row.get::<bool>(0),
        )?
    {
        return Ok(None);
    }
    let mut root: Option<String> = tx
        .query_row(
            "SELECT capability_root FROM trigger_outputs WHERE run_id=?1",
            params![job.run_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if root.is_none() {
        root = predecessor
            .map(str::to_owned)
            .or_else(|| Some(job.run_id.clone()));
        if tx.execute(
            "UPDATE trigger_outputs SET capability_root=?2 WHERE run_id=?1",
            params![job.run_id, root],
        )? == 0
        {
            return Ok(None);
        }
    }
    let root = root.ok_or(Fault::Internal)?;
    Ok(Some(ExecutionMcp {
        path: format!("/trigger-sessions/{root}/mcp"),
        token: token(key, &root),
    }))
}

// Ordinary worker success must honor the same requirements as tool completion.
pub(super) fn check_report(tx: &Transaction<'_>, run: &str) -> Result<()> {
    let finished = tx
        .query_row(
            "SELECT finished FROM trigger_outputs WHERE run_id=?1
             AND NOT EXISTS(SELECT 1 FROM trigger_implicit_replies WHERE run_id=?1)",
            params![run],
            |row| row.get::<bool>(0),
        )
        .optional()?;
    if finished == Some(false) {
        return Err(Fault::Conflict(MISSING_FINISH.into()));
    }
    Ok(())
}

pub(super) fn claim_reply(
    tx: &Transaction<'_>,
    org: &str,
    connection: &str,
    service: Service,
    now: i64,
) -> Result<Option<Delivery>> {
    #[allow(clippy::type_complexity)]
    let row: Option<(String, String, String, String, i64, bool)> = tx
        .query_row(
            "SELECT d.id,d.run_id,o.target,d.body,d.attempts,r.local_agent_id IS NOT NULL
         FROM trigger_replies d JOIN trigger_outputs o ON o.run_id=d.run_id
         JOIN runs r ON r.id=o.run_id
         WHERE r.org=?1 AND o.connection=?2 AND o.service=?3 AND d.state='ready' AND d.due_ms<=?4
         ORDER BY d.due_ms,d.id LIMIT 1",
            params![org, connection, service.as_str(), now],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((id, run_id, target, body, attempts, has_agent)) = row else {
        return Ok(None);
    };
    let generation = super::id();
    if tx.execute(
        "UPDATE trigger_replies SET state='sending',due_ms=?2,generation=?3,attempts=attempts+1
         WHERE id=?1 AND state='ready'",
        params![id, now.saturating_add(crate::replies::CLAIM_MS), generation],
    )? != 1
    {
        return Err(Fault::Internal);
    }
    Ok(Some(Delivery {
        run_id,
        reply_id: Some(id),
        body: Some(body),
        generation,
        status: String::new(),
        target: serde_json::from_str(&target)?,
        attempts: attempts + 1,
        has_agent,
    }))
}

#[derive(Debug)]
pub(crate) struct Capability {
    service: Option<String>,
    maximum: Option<i64>,
    required: bool,
    pub(crate) finished: bool,
    pub(crate) tools: model::chat_tools::Grants,
    pub(crate) org: String,
    pub(crate) execution: String,
    pub(crate) has_agent: bool,
}

impl Capability {
    pub(crate) fn reply_available(&self) -> bool {
        self.service.is_some() && self.maximum != Some(0) && !self.finished
    }
}

pub(super) fn lookup(
    db: &Connection,
    root: &str,
    execution: Option<&str>,
    now: i64,
) -> Result<Capability> {
    // Only a single live run on the bound worker and agent can use this session.
    let (mut capability, compiled): (Capability, String) = db.query_row(
        "SELECT o.service,o.maximum,o.required,o.finished,r.org,v.compiled,r.id,r.local_agent_id IS NOT NULL
         FROM trigger_outputs o JOIN runs r ON r.id=o.run_id
         JOIN trigger_revisions v ON v.org=r.org AND v.name=r.trigger_name AND v.version=r.trigger_revision
         JOIN runs anchor ON anchor.id=o.capability_root AND anchor.org=r.org
           AND anchor.workspace=r.workspace AND anchor.worker=r.worker
           AND (r.id=anchor.id OR r.resume_agent_id=anchor.local_agent_id)
         JOIN workers pw ON pw.id=r.worker AND pw.org=r.org AND pw.revoked_ms IS NULL
         LEFT JOIN run_idle idle ON idle.run_id=r.id
         WHERE o.capability_root=?1 AND (CAST(?3 AS TEXT) IS NULL OR r.id=?3)
           AND r.state IN ('leased','running') AND r.lease_until_ms>?2 AND r.deadline_ms>?2
           AND (idle.idle_until_ms IS NULL OR idle.idle_until_ms>?2)
           AND r.workspace IN (SELECT value FROM json_each(pw.workspaces))
         ORDER BY CASE WHEN o.service IS NOT NULL AND COALESCE(o.maximum,1)>0 AND o.finished=FALSE
                     THEN 0 ELSE 1 END,CASE WHEN o.finished=FALSE THEN 0 ELSE 1 END,r.run_order LIMIT 1",
        params![root, now, execution],
        |row| {
            Ok((Capability {
                service: row.get(0)?,
                maximum: row.get(1)?,
                required: row.get(2)?,
                finished: row.get(3)?,
                org: row.get(4)?,
                execution: row.get(6)?,
                has_agent: row.get(7)?,
                tools: Default::default(),
            }, row.get(5)?))
        },
    )
    .optional()?
    .ok_or_else(|| Fault::Conflict("Execution is no longer active in this session".into()))?;
    capability.tools = serde_json::from_str::<Trigger>(&compiled)?.run.tools;
    Ok(capability)
}

impl Store {
    pub(super) fn verify_trigger_mcp(&self, root: &str, auth: &str) -> Result<()> {
        if auth.len() != 64
            || Uuid::parse_str(root).is_err()
            || !bool::from(
                token(&self.bootstrap, root)
                    .as_bytes()
                    .ct_eq(auth.as_bytes()),
            )
        {
            return Err(Fault::Unauthorized);
        }
        Ok(())
    }

    pub(crate) fn trigger_capability(
        &self,
        root: &str,
        auth: &str,
        now: i64,
    ) -> Result<Capability> {
        self.verify_trigger_mcp(root, auth)?;
        let db = self.lock()?;
        lookup(&db, root, None, now)
    }

    pub(crate) fn queue_trigger_reply(
        &self,
        root: &str,
        auth: &str,
        execution: &str,
        request_id: &str,
        body: &str,
        now: i64,
    ) -> Result<String> {
        self.verify_trigger_mcp(root, auth)?;
        if body.trim().is_empty() || body.contains('\0') || body.len() > 32_768 {
            return Err(Fault::Invalid("Reply must contain 1 to 32768 bytes".into()));
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let cap = lookup(&tx, root, Some(execution), now)?;
        let original: Option<(String, String)> = tx
            .query_row(
                "SELECT body,state FROM trigger_replies WHERE run_id=?1 AND request_id=?2",
                params![execution, request_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((original, state)) = original {
            return if original == body {
                Ok(state)
            } else {
                Err(Fault::Conflict("Reply request ID is already used".into()))
            };
        }
        if !cap.reply_available() {
            return Err(Fault::Conflict(
                "Reply is not available for this execution".into(),
            ));
        }
        let body_limit = match cap.service.as_deref() {
            Some("discord") => 2_000,
            Some("slack") => 4_000,
            _ => 32_768,
        };
        if body.chars().count() > body_limit {
            return Err(Fault::Invalid(
                "Reply exceeds destination length limit".into(),
            ));
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM trigger_replies WHERE run_id=?1",
            params![execution],
            |row| row.get(0),
        )?;
        if cap.maximum.is_some_and(|max| count >= max) {
            return Err(Fault::Conflict(
                "Reply limit reached for this execution".into(),
            ));
        }
        tx.execute(
            "INSERT INTO trigger_replies(id,run_id,request_id,body,state,due_ms)
             VALUES(?1,?2,?3,?4,'ready',?5)",
            params![id(), execution, request_id, body, now],
        )?;
        tx.commit()?;
        Ok("ready".into())
    }

    pub(crate) fn finish_trigger_execution(
        &self,
        root: &str,
        auth: &str,
        execution: &str,
        now: i64,
    ) -> Result<()> {
        self.verify_trigger_mcp(root, auth)?;
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let cap = lookup(&tx, root, Some(execution), now)?;
        if cap.required
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM trigger_replies WHERE run_id=?1 AND state='sent')",
                params![execution],
                |row| row.get::<bool>(0),
            )?
        {
            return Err(Fault::Conflict(
                "A required reply has not been delivered".into(),
            ));
        }
        tx.execute(
            "UPDATE trigger_outputs SET finished=TRUE WHERE run_id=?1",
            params![execution],
        )?;
        tx.commit()?;
        Ok(())
    }
}
