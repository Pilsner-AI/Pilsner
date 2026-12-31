//! Host-private, bounded registration state. Never stores raw push tokens.
use super::*;

const LEASE_MS: i64 = 48 * 60 * 60 * 1000;
const MAX_REGISTRATIONS: i64 = 1024;
const MAX_OUTBOX: i64 = 4096;
const MAX_OUTBOX_ATTEMPTS: i64 = 5;

const PUSH_TTL_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MobilePushTransport {
    #[default]
    Socket,
    #[serde(rename = "socketReceipts")]
    SocketReceipts,
    // Keep reading persisted settings and old queue rows from installations
    // that used this transport. The daemon never dispatches them.
    Expo,
}
impl MobilePushTransport {
    fn name(self) -> &'static str {
        match self {
            Self::Socket | Self::SocketReceipts => "socket",
            Self::Expo => "expo",
        }
    }
}

#[derive(Clone)]
pub struct MobilePushEvent {
    pub kind: String,
    pub workspace_id: String,
    pub resource_id: String,
    pub transport: MobilePushTransport,
}

pub struct MobilePushClaim {
    pub event: MobilePushEvent,
    pub attempts: i64,
    pub ticket: Option<String>,
    pub targets: Vec<([u8; 32], [u8; 32])>,
    id: String,
    claim: String,
}

impl MobilePushClaim {
    /// Stable across retries; a transport never needs workspace or account IDs.
    pub fn delivery_id(&self) -> &str {
        &self.id
    }
}

#[derive(Clone, Copy)]
pub enum MobilePushFailure {
    AdapterUnavailable,
    ProviderUnavailable,
    RateLimited,
    InvalidCredentials,
    InvalidDevice,
    Rejected,
    MissingReceipt,
}
impl MobilePushFailure {
    fn code(self) -> &'static str {
        match self {
            Self::AdapterUnavailable => "adapter_unavailable",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::RateLimited => "rate_limited",
            Self::InvalidCredentials => "invalid_credentials",
            Self::InvalidDevice => "invalid_device",
            Self::Rejected => "provider_rejected",
            Self::MissingReceipt => "receipt_pending",
        }
    }
}

pub enum MobilePushDisposition {
    HandedOff,
    Ticket(String),
    Accepted,
    Suppressed,
    Retry(MobilePushFailure),
    Failed(MobilePushFailure),
}

pub struct PushCiphertext {
    pub owner: [u8; 32],
    pub fingerprint: [u8; 32],
    pub sealed: Vec<u8>,
    pub preferences: Option<Value>,
}

impl Store {
    /// Called on the serialized host writer when its delivery settings change.
    pub fn set_workflow_push_transport(
        &mut self,
        transport: Option<MobilePushTransport>,
    ) -> Result<()> {
        match transport {
            Some(t @ (MobilePushTransport::Socket | MobilePushTransport::SocketReceipts)) => {
                self.0.execute(
                    "INSERT OR REPLACE INTO temp.workflow_push_mode VALUES(1,?1)",
                    [t == MobilePushTransport::SocketReceipts],
                )?;
            }
            _ => {
                self.0.execute("DELETE FROM temp.workflow_push_mode", [])?;
            }
        }
        Ok(())
    }

    pub fn clear_pending_mobile_push(&mut self) -> Result<()> {
        self.0.execute(
            "DELETE FROM mobile_push_outbox WHERE completed_ms IS NULL",
            [],
        )?;
        Ok(())
    }

    /// Capture the recipients at enqueue time. A device added later must not
    /// receive a previous device's notifications, even when a token is reused.
    pub fn enqueue_mobile_push(&mut self, event: &MobilePushEvent, now: i64) -> Result<()> {
        let tx = self.0.transaction()?;
        Self::enqueue_push_in(&tx, event, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Capture a review and its recipients in the transaction that creates it.
    pub(crate) fn queue_workflow_review(
        db: &Connection,
        kind: &str,
        workspace: &str,
        run: &str,
    ) -> Result<()> {
        let mode = db.prepare_cached(
            "SELECT receipts,CAST(unixepoch('subsec')*1000 AS INTEGER) FROM temp.workflow_push_mode",
        )?.query_row([], |row| Ok((row.get::<_, bool>(0)?, row.get::<_, i64>(1)?))).optional()?;
        let Some((receipts, now)) = mode else {
            return Ok(());
        };
        let event = MobilePushEvent {
            kind: kind.to_owned(),
            workspace_id: workspace.to_owned(),
            resource_id: run.to_owned(),
            transport: if receipts {
                MobilePushTransport::SocketReceipts
            } else {
                MobilePushTransport::Socket
            },
        };
        Self::enqueue_push_in(db, &event, now)
    }

    fn enqueue_push_in(tx: &Connection, event: &MobilePushEvent, now: i64) -> Result<()> {
        ensure!(
            matches!(
                event.kind.as_str(),
                "agent_permission"
                    | "agent_error"
                    | "agent_finished"
                    | "terminal_needs_input"
                    | "terminal_finished"
                    | "swarm_approval"
                    | "swarm_evidence"
                    | "experiment_review"
            ),
            "invalid notification kind"
        );
        ensure!(
            [&event.workspace_id, &event.resource_id]
                .into_iter()
                .all(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)),
            "invalid push scope"
        );
        let recipients = {
            let mut statement = tx.prepare(
                "SELECT owner,fingerprint FROM mobile_push_registrations AS device WHERE expires_ms>?1 AND
                ((preferences IS NULL AND ?2 IN ('agent_permission','agent_finished','terminal_needs_input','terminal_finished')) OR
                (json_extract(preferences,'$.enabled')=1 AND json_extract(preferences,CASE ?2
                    WHEN 'agent_permission' THEN '$.events.agentPermission'
                    WHEN 'agent_error' THEN '$.events.agentError'
                    WHEN 'agent_finished' THEN '$.events.agentFinished'
                    WHEN 'terminal_needs_input' THEN '$.events.terminalNeedsInput'
                    WHEN 'terminal_finished' THEN '$.events.terminalFinished'
                    ELSE '$.events.workflowReview' END)=1))
                AND (?2 NOT IN ('swarm_approval','swarm_evidence','experiment_review') OR NOT EXISTS (
                    SELECT 1 FROM mobile_push_targets t JOIN mobile_push_outbox o ON o.id=t.event_id
                    WHERE t.owner=device.owner AND t.fingerprint=device.fingerprint
                      AND o.attempts=0 AND o.completed_ms IS NULL AND o.kind=?2
                      AND o.workspace_id=?4 AND o.resource_id=?5 AND o.requires_receipt=?6
                ))
                ORDER BY owner LIMIT ?3",
            )?;
            statement
                .query_map(
                    params![
                        now,
                        event.kind,
                        MAX_REGISTRATIONS,
                        event.workspace_id,
                        event.resource_id,
                        event.transport == MobilePushTransport::SocketReceipts
                    ],
                    |row| Ok((row.get::<_, [u8; 32]>(0)?, row.get::<_, [u8; 32]>(1)?)),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if recipients.is_empty() {
            return Ok(());
        }
        let group = match event.transport {
            MobilePushTransport::Socket => MAX_REGISTRATIONS as usize,
            MobilePushTransport::SocketReceipts | MobilePushTransport::Expo => 1,
        };
        for batch in recipients.chunks(group) {
            let key = id("push");
            tx.execute(
                "INSERT INTO mobile_push_outbox(id,kind,workspace_id,resource_id,transport,created_ms,next_attempt_ms,requires_receipt)
                 VALUES(?1,?2,?3,?4,?5,?6,?6,?7)",
                params![key,event.kind,event.workspace_id,event.resource_id,event.transport.name(),now,
                    event.transport == MobilePushTransport::SocketReceipts],
            )?;
            for (owner, fingerprint) in batch {
                tx.execute(
                    "INSERT INTO mobile_push_targets(event_id,owner,fingerprint) VALUES(?1,?2,?3)",
                    params![key, owner, fingerprint],
                )?;
            }
        }
        tx.execute("DELETE FROM mobile_push_outbox WHERE id IN (SELECT id FROM mobile_push_outbox ORDER BY (in_flight_until_ms>?1) IS TRUE DESC, completed_ms IS NULL DESC,created_ms DESC,rowid DESC LIMIT -1 OFFSET ?2)",params![now,MAX_OUTBOX])?;
        Ok(())
    }

    /// Restart is safe: the opaque lease, not just the row ID, owns the result.
    pub fn claim_mobile_push(&mut self, now: i64) -> Result<Option<MobilePushClaim>> {
        let tx = self.0.transaction()?;
        tx.execute(
            "DELETE FROM mobile_push_outbox WHERE created_ms<=?1",
            [now.saturating_sub(PUSH_TTL_MS)],
        )?;
        tx.execute("UPDATE mobile_push_outbox SET completed_ms=?1,outcome='failed',last_error='claim_expired',claim_id=NULL,in_flight_until_ms=NULL,ticket=NULL WHERE completed_ms IS NULL AND attempts>=?2 AND in_flight_until_ms<=?1",params![now,MAX_OUTBOX_ATTEMPTS])?;
        let claim = id("lease");
        let item = tx.query_row(
            "UPDATE mobile_push_outbox SET attempts=attempts+1,claim_id=?2,in_flight_until_ms=?3 WHERE id=(
                SELECT id FROM mobile_push_outbox WHERE completed_ms IS NULL AND attempts<?4 AND next_attempt_ms<=?1
                AND (in_flight_until_ms IS NULL OR in_flight_until_ms<=?1)
                ORDER BY next_attempt_ms,created_ms,rowid LIMIT 1)
                RETURNING id,kind,workspace_id,resource_id,transport,attempts,ticket,requires_receipt",
            params![now,claim,now.saturating_add(60_000),MAX_OUTBOX_ATTEMPTS],
            |row| Ok(MobilePushClaim {
                id:row.get(0)?,claim:claim.clone(),
                event:MobilePushEvent {
                    kind:row.get(1)?,workspace_id:row.get(2)?,resource_id:row.get(3)?,
                    transport:if row.get::<_, bool>(7)? { MobilePushTransport::SocketReceipts }
                        else if row.get::<_, String>(4)? == "expo" {MobilePushTransport::Expo}
                        else {MobilePushTransport::Socket},
                },
                attempts:row.get(5)?,ticket:row.get(6)?,targets:Vec::new(),
            }),
        ).optional()?;
        let Some(mut item) = item else {
            tx.commit()?;
            return Ok(None);
        };
        item.targets = tx.prepare("SELECT owner,fingerprint FROM mobile_push_targets WHERE event_id=?1 ORDER BY owner")?
            .query_map([&item.id],|r| Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        tx.commit()?;
        Ok(Some(item))
    }

    pub fn finish_mobile_push(
        &mut self,
        item: &MobilePushClaim,
        now: i64,
        result: MobilePushDisposition,
    ) -> Result<bool> {
        use MobilePushDisposition::*;
        let tx = self.0.transaction()?;
        let active = tx.query_row("SELECT EXISTS(SELECT 1 FROM mobile_push_outbox WHERE id=?1 AND claim_id=?2 AND in_flight_until_ms>?3 AND completed_ms IS NULL)",params![item.id,item.claim,now],|r| r.get::<_,bool>(0))?;
        if !active {
            return Ok(false);
        }
        let (outcome, failure) = match result {
            Ticket(ticket) => {
                ensure!(
                    item.event.transport == MobilePushTransport::Expo
                        && item.ticket.is_none()
                        && !ticket.is_empty()
                        && ticket.len() <= 128
                        && ticket
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                    "invalid provider ticket"
                );
                tx.execute("UPDATE mobile_push_outbox SET ticket=?2,attempts=0,next_attempt_ms=?3,in_flight_until_ms=NULL,claim_id=NULL,last_error=NULL WHERE id=?1",
                    params![item.id,ticket,now.saturating_add(900_000)])?;
                tx.commit()?;
                return Ok(true);
            }
            Retry(failure) if item.attempts < MAX_OUTBOX_ATTEMPTS => {
                let delay = if item.ticket.is_some() {
                    300_000
                } else if matches!(failure, MobilePushFailure::RateLimited) {
                    60_000
                } else {
                    2_000 << (item.attempts - 1)
                };
                tx.execute("UPDATE mobile_push_outbox SET next_attempt_ms=?2,claim_id=NULL,in_flight_until_ms=NULL,last_error=?3 WHERE id=?1",params![item.id,now.saturating_add(delay),failure.code()])?;
                tx.commit()?;
                return Ok(true);
            }
            Failed(reason) | Retry(reason) => ("failed", Some(reason.code())),
            HandedOff => ("handed_off", None),
            Accepted => ("accepted", None),
            Suppressed => ("suppressed", None),
        };
        if failure == Some("invalid_device") && item.event.transport != MobilePushTransport::Socket
        {
            tx.execute("DELETE FROM mobile_push_registrations WHERE (owner,fingerprint) IN (SELECT owner,fingerprint FROM mobile_push_targets WHERE event_id=?1)",[&item.id])?;
        }
        tx.execute(
            "DELETE FROM mobile_push_targets WHERE event_id=?1",
            [&item.id],
        )?;
        tx.execute("UPDATE mobile_push_outbox SET claim_id=NULL,in_flight_until_ms=NULL,ticket=NULL,completed_ms=?2,outcome=?3,last_error=?4,workspace_id='',resource_id='' WHERE id=?1",params![item.id,now,outcome,failure])?;
        tx.commit()?;
        Ok(true)
    }

    pub fn mobile_push_status(&self, now: i64) -> Result<Value> {
        Ok(self.0.query_row("SELECT
            (SELECT count(*) FROM mobile_push_registrations WHERE expires_ms>?1),
            count(*) FILTER (WHERE completed_ms IS NULL AND ticket IS NULL),
            count(*) FILTER (WHERE completed_ms IS NULL AND ticket IS NOT NULL),
            count(*) FILTER (WHERE outcome='handed_off'), count(*) FILTER (WHERE outcome='accepted'),
            count(*) FILTER (WHERE outcome='failed'),
            (SELECT last_error FROM mobile_push_outbox WHERE last_error IS NOT NULL AND created_ms>?2 ORDER BY coalesce(completed_ms,created_ms) DESC LIMIT 1)
            FROM mobile_push_outbox WHERE created_ms>?2",params![now,now.saturating_sub(PUSH_TTL_MS)],|row| {
                Ok(serde_json::json!({
                    "devices":row.get::<_,i64>(0)?,"pending":row.get::<_,i64>(1)?,
                    "receipts":row.get::<_,i64>(2)?,"handedOff":row.get::<_,i64>(3)?,
                    "accepted":row.get::<_,i64>(4)?,"failed":row.get::<_,i64>(5)?,
                    "lastError":row.get::<_,Option<String>>(6)?,
                }))
            })?)
    }

    /// Replace an active fingerprint only if this socket proved its prior token.
    pub fn register_mobile_push(
        &mut self,
        owner: [u8; 32],
        fingerprint: [u8; 32],
        prior: Option<[u8; 32]>,
        sealed: &[u8],
        preferences: Option<&Value>,
        now: i64,
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute(
            "DELETE FROM mobile_push_registrations WHERE expires_ms<=?1",
            [now],
        )?;
        let before = tx
            .query_row(
                "SELECT fingerprint,preferences FROM mobile_push_registrations WHERE owner=?1",
                [owner.as_slice()],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()?;
        if let Some((existing, _)) = &before {
            ensure!(
                existing == &fingerprint || prior.is_some_and(|prior| existing == &prior),
                "mobile push registration could not be changed"
            );
        } else {
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM mobile_push_registrations",
                [],
                |row| row.get(0),
            )?;
            ensure!(count < MAX_REGISTRATIONS, "mobile push registry is full");
        }
        // Missing preferences preserve the existing device preference.
        if preferences
            .is_some_and(|p| p["enabled"] != true || p["events"]["workflowReview"] != true)
        {
            // Turning alerts back on must not revive an older unsent review.
            tx.execute("DELETE FROM mobile_push_targets WHERE owner=?1 AND fingerprint=?2
                AND event_id IN (SELECT id FROM mobile_push_outbox WHERE kind IN
                    ('experiment_review','swarm_approval','swarm_evidence') AND completed_ms IS NULL)",
                params![owner.as_slice(), fingerprint.as_slice()])?;
        }
        let preferences = preferences
            .map(serde_json::to_string)
            .transpose()?
            .or_else(|| {
                before
                    .as_ref()
                    .and_then(|(_, preferences)| preferences.clone())
            });
        // A reconnect can renew the same token under a different admission.
        tx.execute(
            "INSERT INTO mobile_push_registrations(owner,fingerprint,sealed,preferences,expires_ms)
             VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(owner) DO UPDATE SET fingerprint=excluded.fingerprint,
                sealed=excluded.sealed,preferences=excluded.preferences,expires_ms=excluded.expires_ms",
            params![
                owner.as_slice(),
                fingerprint.as_slice(),
                sealed,
                preferences,
                now.saturating_add(LEASE_MS)
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Offer ciphertext only to a private reader with the separate installation key.
    pub fn mobile_push_ciphertexts(path: &Path, now: i64) -> Result<Vec<PushCiphertext>> {
        let db = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.pragma_update(None, "trusted_schema", false)?;
        let mut statement = db.prepare(
            "SELECT owner,fingerprint,sealed,preferences FROM mobile_push_registrations
             WHERE expires_ms>?1 ORDER BY owner LIMIT ?2",
        )?;
        let rows = statement.query_map(params![now, MAX_REGISTRATIONS], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (owner, fingerprint, sealed, prefs) = row?;
            ensure!(
                (28..=512).contains(&sealed.len()),
                "Invalid private mobile push registration"
            );
            let invalid = |_| anyhow::anyhow!("Invalid private mobile push registration");
            result.push(PushCiphertext {
                owner: owner.try_into().map_err(invalid)?,
                fingerprint: fingerprint.try_into().map_err(invalid)?,
                sealed,
                preferences: prefs.as_deref().map(serde_json::from_str).transpose()?,
            });
        }
        Ok(result)
    }

    /// A repeated or cross-device unregister is an indistinguishable no-op.
    pub fn unregister_mobile_push(&mut self, owner: [u8; 32], fingerprint: [u8; 32]) -> Result<()> {
        self.0.execute(
            "DELETE FROM mobile_push_registrations WHERE owner=?1 AND fingerprint=?2",
            params![owner.as_slice(), fingerprint.as_slice()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v29_upgrade_backup_restore_and_scoped_registration_lifecycle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let database = dir.path().join("host.db");
        let backups = dir.path().join("history");
        crate::schema::host_at_version(&database, 29)?;
        let mut store = Store::open_with_backups(&database, &backups)?;
        let previous = std::fs::read_dir(&backups)?.next().unwrap()?.path();
        let old = Connection::open(previous)?;
        assert!(
            !old.prepare("SELECT 1 FROM pragma_table_info('queue') WHERE name='turn_trigger'")?
                .exists([])?
        );
        assert_eq!(
            old.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
            29
        );
        assert!(
            !old.prepare("SELECT name FROM sqlite_schema WHERE name='mobile_push_registrations'")?
                .exists([])?
        );

        let a = [1; 32];
        let b = [2; 32];
        let c = [3; 32];
        let first = [4; 32];
        let next = [5; 32];
        let foreign = [6; 32];
        let prefs = serde_json::json!({"enabled":false});
        store.register_mobile_push(a, first, None, &[0; 32], Some(&prefs), 10)?;
        store.register_mobile_push(a, first, None, &[0; 32], None, 11)?;
        assert!(
            store
                .register_mobile_push(b, first, None, &[0; 32], None, 12)
                .is_err()
        );
        store.unregister_mobile_push(b, first)?;
        assert!(
            store
                .register_mobile_push(a, next, None, &[0; 32], None, 12)
                .is_err()
        );
        store.register_mobile_push(a, next, Some(first), &[0; 32], None, 12)?;
        store.register_mobile_push(b, foreign, None, &[0; 32], None, 12)?;
        let snapshot = dir.path().join("push-snapshot.db");
        store.backup(&snapshot)?;
        let restored = dir.path().join("restore.db");
        Store::copy_host(&snapshot, &restored)?;
        let mut recovered = Store::open(&restored)?;
        let row: (Vec<u8>, String) = recovered.0.query_row(
            "SELECT fingerprint,preferences FROM mobile_push_registrations WHERE owner=?1",
            [a.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(row, (next.to_vec(), prefs.to_string()));
        recovered.unregister_mobile_push(a, first)?;
        assert!(
            recovered
                .register_mobile_push(c, next, None, &[0; 32], None, 13)
                .is_err()
        );
        recovered.unregister_mobile_push(a, next)?;
        recovered.unregister_mobile_push(a, next)?;
        recovered.register_mobile_push(c, next, None, &[0; 32], None, 13)?;
        recovered.register_mobile_push(a, foreign, None, &[0; 32], None, LEASE_MS + 13)?;
        let count: i64 =
            recovered
                .0
                .query_row("SELECT count(*) FROM mobile_push_registrations", [], |r| {
                    r.get(0)
                })?;
        assert_eq!(count, 1);
        Ok(())
    }

    fn queue(store: &mut Store, transport: MobilePushTransport) -> Result<()> {
        store.register_mobile_push([1; 32], [2; 32], None, &[3; 32], None, 1)?;
        store.enqueue_mobile_push(
            &MobilePushEvent {
                kind: "agent_permission".into(),
                workspace_id: "workspace".into(),
                resource_id: "agent".into(),
                transport,
            },
            100,
        )
    }

    #[test]
    fn receipt_delivery_is_per_device_and_retry_does_not_resend_to_peers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.db");
        let mut db = Store::open(&path)?;
        db.register_mobile_push([4; 32], [5; 32], None, &[6; 32], None, 1)?;
        queue(&mut db, MobilePushTransport::SocketReceipts)?;
        let a = db.claim_mobile_push(100)?.unwrap();
        let b = db.claim_mobile_push(100)?.unwrap();
        assert!(a.event.transport == MobilePushTransport::SocketReceipts);
        assert_eq!(a.targets, vec![([1; 32], [2; 32])]);
        assert_eq!(b.targets, vec![([4; 32], [5; 32])]);
        assert_ne!(a.delivery_id(), b.delivery_id());
        db.finish_mobile_push(&a, 101, MobilePushDisposition::Accepted)?;
        db.finish_mobile_push(
            &b,
            101,
            MobilePushDisposition::Retry(MobilePushFailure::RateLimited),
        )?;
        drop(db);
        let mut db = Store::open(&path)?;
        assert!(db.claim_mobile_push(60_100)?.is_none());
        let retry = db.claim_mobile_push(60_101)?.unwrap();
        assert_eq!(retry.delivery_id(), b.delivery_id());
        assert_eq!(retry.targets, b.targets);
        db.register_mobile_push([4; 32], [7; 32], Some([5; 32]), &[8; 32], None, 60_102)?;
        db.finish_mobile_push(
            &retry,
            60_103,
            MobilePushDisposition::Failed(MobilePushFailure::InvalidDevice),
        )?;
        let stats = db.mobile_push_status(60_104)?;
        assert_eq!(stats["devices"], 2);
        assert_eq!(stats["accepted"], 1);
        assert_eq!(stats["failed"], 1);
        assert!(db.claim_mobile_push(60_105)?.is_none());
        Ok(())
    }

    #[test]
    fn lost_claims_expire_and_cannot_acknowledge_a_later_attempt() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(&dir.path().join("host.db"))?;
        queue(&mut store, MobilePushTransport::Socket)?;
        let first = store.claim_mobile_push(100)?.unwrap();
        assert!(store.claim_mobile_push(60_099)?.is_none());
        let second = store.claim_mobile_push(60_100)?.unwrap();
        assert!(!store.finish_mobile_push(&first, 60_110, MobilePushDisposition::HandedOff)?);
        assert!(store.finish_mobile_push(
            &second,
            60_111,
            MobilePushDisposition::Retry(MobilePushFailure::AdapterUnavailable)
        )?);
        assert!(store.claim_mobile_push(64_110)?.is_none());
        for i in 0..3 {
            assert_eq!(
                store
                    .claim_mobile_push(64_111 + i * 60_000)?
                    .unwrap()
                    .attempts,
                3 + i
            );
        }
        assert!(store.claim_mobile_push(244_111)?.is_none());
        assert_eq!(store.mobile_push_status(244_111)?["failed"], 1);
        Ok(())
    }

    #[test]
    fn provider_ticket_survives_restart_without_resending_or_revoking_a_replacement() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.db");
        let mut store = Store::open(&path)?;
        queue(&mut store, MobilePushTransport::Expo)?;
        let first = store.claim_mobile_push(100)?.unwrap();
        assert!(store.finish_mobile_push(
            &first,
            101,
            MobilePushDisposition::Ticket("abc-123".into())
        )?);
        drop(store);
        let mut store = Store::open(&path)?;
        assert_eq!(store.mobile_push_status(102)?["receipts"], 1);
        assert!(store.claim_mobile_push(900_100)?.is_none());
        let receipt = store.claim_mobile_push(900_101)?.unwrap();
        assert_eq!(receipt.ticket.as_deref(), Some("abc-123"));
        assert_eq!(receipt.attempts, 1);
        store.register_mobile_push([1; 32], [4; 32], Some([2; 32]), &[3; 32], None, 900_102)?;
        store.finish_mobile_push(
            &receipt,
            900_103,
            MobilePushDisposition::Failed(MobilePushFailure::InvalidDevice),
        )?;
        let summary = store.mobile_push_status(900_104)?;
        assert_eq!(summary["devices"], 1);
        assert_eq!(summary["failed"], 1);
        assert_eq!(summary["receipts"], 0);
        assert_eq!(summary["lastError"], "invalid_device");
        assert!(!summary.to_string().contains("abc-123"));
        assert!(store.claim_mobile_push(999_999)?.is_none());
        Ok(())
    }
}
