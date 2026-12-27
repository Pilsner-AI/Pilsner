use super::*;
use crate::model::chat_tools::{Action, Grant, Provider};

#[derive(Clone, Debug)]
pub(crate) struct Scope {
    pub org: String,
    pub grant: Grant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Destination {
    pub channel: String,
    pub slack_thread: Option<String>,
    pub discord_parent: Option<String>,
    pub thread: Option<ContextualThread>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContextualThread {
    pub message: String,
    pub name: String,
}

impl ContextualThread {
    pub(crate) fn valid(&self) -> bool {
        model::chat_tools::snowflake(&self.message)
            && !self.name.trim().is_empty()
            && self.name.encode_utf16().count() <= 100
            && !self.name.chars().any(char::is_control)
    }
}

pub(crate) struct Post<'a> {
    pub provider: Provider,
    pub destination: &'a Destination,
    pub request_id: &'a str,
    pub body: &'a str,
}

pub(crate) struct Delivery {
    pub id: String,
    pub destination: Destination,
    pub body: String,
    pub attempts: i64,
    pub generation: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    pub receipt_id: String,
    pub state: String,
}

fn scope(cap: trigger_outputs::Capability, provider: Provider, action: Action) -> Result<Scope> {
    let grant = cap
        .tools
        .into_iter()
        .find_map(|(key, grant)| {
            (key == provider && grant.actions.contains(&action)).then_some(grant)
        })
        .ok_or_else(|| Fault::Conflict("This integration action is not granted.".into()))?;
    Ok(Scope {
        org: cap.org,
        grant,
    })
}

impl Scope {
    pub(crate) fn allows(&self, channel: &str) -> bool {
        self.grant.channels.iter().any(|id| id == channel)
    }
}

type Stored = (String, String, String, String, String, String);

fn original(db: &Connection, execution: &str, request: &str) -> Result<Option<Stored>> {
    Ok(db
        .query_row(
            "SELECT id,state,connection,service,context,body FROM trigger_chat_posts
         WHERE run_id=?1 AND request_id=?2",
            params![execution, request],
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
        .optional()?)
}

impl Store {
    pub(crate) fn trigger_chat_scope(
        &self,
        root: &str,
        auth: &str,
        execution: &str,
        provider: Provider,
        action: Action,
        now: i64,
    ) -> Result<Scope> {
        self.verify_trigger_mcp(root, auth)?;
        let db = self.lock()?;
        let cap = trigger_outputs::lookup(&db, root, Some(execution), now)?;
        if cap.finished && action == Action::Read {
            return Err(Fault::Conflict("Execution is already finished.".into()));
        }
        scope(cap, provider, action)
    }

    pub(crate) fn trigger_chat_post_receipt(
        &self,
        root: &str,
        auth: &str,
        execution: &str,
        post: Post<'_>,
        now: i64,
    ) -> Result<Option<Receipt>> {
        self.verify_trigger_mcp(root, auth)?;
        let db = self.lock()?;
        let cap = trigger_outputs::lookup(&db, root, Some(execution), now)?;
        let finished = cap.finished;
        let scope = scope(cap, post.provider, Action::Post)?;
        if let Some((receipt_id, state, connection, service, target, body)) =
            original(&db, execution, post.request_id)?
        {
            let target: Destination = serde_json::from_str(&target)?;
            if connection != scope.grant.connection
                || service != post.provider.service().as_str()
                || target.channel != post.destination.channel
                || target.slack_thread != post.destination.slack_thread
                || target.thread != post.destination.thread
                || body != post.body
            {
                return Err(Fault::Conflict("Post request ID is already used.".into()));
            }
            return Ok(Some(Receipt { receipt_id, state }));
        }
        if finished {
            return Err(Fault::Conflict("Execution is already finished.".into()));
        }
        Ok(None)
    }

    pub(crate) fn queue_trigger_chat_post(
        &self,
        root: &str,
        auth: &str,
        execution: &str,
        post: Post<'_>,
        now: i64,
    ) -> Result<Receipt> {
        self.verify_trigger_mcp(root, auth)?;
        if post.body.trim().is_empty()
            || post.body.contains('\0')
            || post.body.encode_utf16().count() > post.provider.content_limit()
        {
            return Err(Fault::Invalid(
                "Post text is empty or exceeds the provider limit.".into(),
            ));
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let cap = trigger_outputs::lookup(&tx, root, Some(execution), now)?;
        let finished = cap.finished;
        let scope = scope(cap, post.provider, Action::Post)?;
        let channel = &post.destination.channel;
        if !post.provider.channel_id(channel)
            || !scope.allows(
                post.destination
                    .discord_parent
                    .as_deref()
                    .unwrap_or(channel),
            )
            || (post.provider == Provider::Slack
                && (post.destination.discord_parent.is_some()
                    || post.destination.thread.is_some()
                    || post
                        .destination
                        .slack_thread
                        .as_ref()
                        .is_some_and(|thread| ReplyTarget::slack(channel, thread).is_none())))
            || (post.provider == Provider::Discord
                && (post.destination.slack_thread.is_some()
                    || post.destination.thread.as_ref().is_some_and(|thread| {
                        post.destination.discord_parent.is_some() || !thread.valid()
                    })
                    || post
                        .destination
                        .discord_parent
                        .as_ref()
                        .is_some_and(|parent| {
                            !post.provider.channel_id(parent) || parent == channel
                        })))
        {
            return Err(Fault::Conflict("This channel is not granted.".into()));
        }
        let service = post.provider.service().as_str();
        let target = serde_json::to_string(post.destination)?;
        let receipt = |(receipt_id, state, connection, prior_service, before, body): Stored| {
            if connection == scope.grant.connection
                && prior_service == service
                && before == target
                && body == post.body
            {
                Ok(Receipt { receipt_id, state })
            } else {
                Err(Fault::Conflict("Post request ID is already used.".into()))
            }
        };
        if let Some(original) = original(&tx, execution, post.request_id)? {
            return receipt(original);
        }
        if finished {
            return Err(Fault::Conflict("Execution is already finished.".into()));
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM trigger_chat_posts WHERE run_id=?1",
            params![execution],
            |row| row.get(0),
        )?;
        if count >= 100 {
            return Err(Fault::Conflict(
                "Post limit reached for this execution.".into(),
            ));
        }
        let receipt_id = id();
        if tx.execute(
            "INSERT INTO trigger_chat_posts(id,run_id,request_id,connection,service,channel,context,body,state,due_ms)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'ready',?9)
             ON CONFLICT(run_id,request_id) DO NOTHING",
            params![receipt_id, execution, post.request_id, scope.grant.connection, service, channel, target, post.body, now],
        )? == 0 {
            return receipt(original(&tx, execution, post.request_id)?.ok_or(Fault::Internal)?);
        }
        tx.commit()?;
        Ok(Receipt {
            receipt_id,
            state: "ready".into(),
        })
    }

    pub(crate) fn claim_chat_post(
        &self,
        org: &str,
        connection: &str,
        service: Service,
        now: i64,
    ) -> Result<Option<Delivery>> {
        if !matches!(service, Service::Slack | Service::Discord) {
            return Ok(None);
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        tx.execute(
            "UPDATE trigger_chat_posts SET state='uncertain',generation=NULL
             WHERE service=?1 AND connection=?2 AND state='sending' AND due_ms<=?3
             AND run_id IN (SELECT id FROM runs WHERE org=?4)",
            params![service.as_str(), connection, now, org],
        )?;
        let entry = tx.query_row(
            "SELECT d.id,d.context,d.body,d.attempts
             FROM trigger_chat_posts d JOIN runs r ON r.id=d.run_id
             WHERE r.org=?1 AND d.connection=?2 AND d.service=?3 AND d.state='ready' AND d.due_ms<=?4
             ORDER BY d.due_ms,d.id LIMIT 1",
            params![org, connection, service.as_str(), now],
            |row| Ok((row.get::<String>(0)?, row.get::<String>(1)?, row.get::<String>(2)?, row.get::<i64>(3)?)),
        ).optional()?;
        let Some((id, target, body, attempts)) = entry else {
            tx.commit()?;
            return Ok(None);
        };
        let generation = super::id();
        if tx.execute(
            "UPDATE trigger_chat_posts SET state='sending',due_ms=?2,generation=?3,attempts=attempts+1
             WHERE id=?1 AND state='ready' AND attempts=?4 AND due_ms<=?5",
            params![id, now.saturating_add(crate::replies::CLAIM_MS), generation, attempts, now],
        )? != 1
        {
            return Ok(None);
        }
        let destination = serde_json::from_str(&target)?;
        tx.commit()?;
        Ok(Some(Delivery {
            id,
            destination,
            body,
            attempts: attempts + 1,
            generation,
        }))
    }

    pub(crate) fn finish_chat_post(&self, job: &Delivery, state: &str, due: i64) -> Result<()> {
        self.lock()?.execute(
            "UPDATE trigger_chat_posts SET state=?3,due_ms=?4,generation=NULL
             WHERE id=?1 AND generation=?2 AND state='sending'",
            params![job.id, job.generation, state, due],
        )?;
        Ok(())
    }
}
