use super::*;

#[derive(Debug, Serialize)]
pub struct UnmatchedEvent {
    pub receipt_id: String,
    pub source: String,
    pub reason: String,
    pub received_ms: i64,
    pub connection: Option<String>,
    pub can_replay: bool,
    pub replay_receipt_id: Option<String>,
}

pub(crate) fn provider_source(source: &str) -> bool {
    matches!(
        source.split_once('.').map(|(prefix, _)| prefix),
        Some("github" | "linear" | "slack" | "discord")
    ) && model::SOURCES.contains(&source)
}

struct StoredEvent {
    source: String,
    route: String,
    reason: String,
    received_ms: i64,
    request: Event,
    replay: Option<String>,
}

impl StoredEvent {
    fn is_routable_provider_event(&self) -> bool {
        self.request.source == self.source
            && provider_source(&self.source)
            && self.route == self.request.connection.as_deref().unwrap_or("")
            && matches!(
                self.reason.as_str(),
                "no_trigger_for_source" | "trigger_filters_rejected"
            )
    }
}

fn unmatched(conn: &Connection, org: &str, receipt: &str) -> Result<StoredEvent> {
    let (source, route, reason, received_ms, request, replay) = conn
        .query_row(
            "SELECT r.source,r.route,r.disposition,r.received_ms,r.request,p.replay
         FROM receipts r LEFT JOIN event_replays p ON p.original=r.id
         WHERE r.org=?1 AND r.id=?2 AND r.disposition IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM runs WHERE receipt=r.id)",
            params![org, receipt],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get::<String>(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?
        .ok_or(Fault::NotFound)?;
    Ok(StoredEvent {
        source,
        route,
        reason,
        received_ms,
        request: serde_json::from_str(&request)?,
        replay,
    })
}

impl Store {
    pub fn unmatched_event(&self, org: &str, auth: &str, receipt: &str) -> Result<UnmatchedEvent> {
        let conn = self.lock()?;
        self.require_scopes(&conn, org, auth, &["activity"])?;
        let event = unmatched(&conn, org, receipt)?;
        let can_replay = event.replay.is_none()
            && event.is_routable_provider_event()
            && match self.require_scopes(&conn, org, auth, &["dispatch"]) {
                Ok(()) => true,
                Err(Fault::Forbidden) => false,
                Err(error) => return Err(error),
            };
        Ok(UnmatchedEvent {
            receipt_id: receipt.to_owned(),
            source: event.source,
            reason: event.reason,
            received_ms: event.received_ms,
            connection: event
                .request
                .connection
                .filter(|value| model::valid_slug(value)),
            can_replay,
            replay_receipt_id: event.replay,
        })
    }

    pub fn replay_event(&self, org: &str, auth: &str, receipt: &str) -> Result<Receipt> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        self.require_scopes(&tx, org, auth, &["activity", "dispatch"])?;
        let mut event = unmatched(&tx, org, receipt)?;
        if let Some(replay) = event.replay {
            return known_receipt(&tx, replay);
        }
        if !event.is_routable_provider_event() {
            return Err(Fault::Conflict(
                "this event cannot be dispatched again".into(),
            ));
        }
        let now = now_ms();
        // An operator replay does not inherit a private provider conversation.
        event.request.chat = None;
        // Use current routing without carrying forward provider reply authority.
        let result = admit(
            &tx,
            org,
            None,
            &format!("replay-{}", id()),
            &event.request,
            now,
        )?;
        if result.duplicate
            || !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE receipt=?1 AND state='queued')",
                params![result.receipt_id],
                |row| row.get::<bool>(0),
            )?
        {
            return Err(Fault::Conflict(
                "No current trigger can queue this event. Check trigger sources, filters, and inputs.".into(),
            ));
        }
        tx.execute(
            "INSERT INTO event_replays(original,replay) VALUES(?1,?2)",
            params![receipt, result.receipt_id],
        )?;
        audit(&tx, org, "replay_event", receipt, now)?;
        tx.commit()?;
        Ok(result)
    }
}
