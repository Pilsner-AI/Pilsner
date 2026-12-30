use crate::{
    store::{Store, StoreError},
    valid_id,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions, TryLockError},
    path::Path,
};

const MAX_PENDING: u32 = 1_000_000;
const MAX_STREAMS: usize = 16;

#[derive(Debug, Serialize)]
pub struct AuditOutbox {
    pub max_pending: u32,
    pub pending: u64,
    pub oldest_pending: Option<i64>,
    pub required_streams: Vec<RequiredStream>,
}

#[derive(Debug, Serialize)]
pub struct RequiredStream {
    pub sink: String,
    pub through: i64,
}

pub(crate) fn protected_floor(db: &Connection, org: &str) -> Result<Option<i64>, StoreError> {
    Ok(db.query_row(
        "SELECT MIN(COALESCE(o.sequence,0)) FROM audit_required_streams r
         LEFT JOIN audit_offsets o ON o.organization_id=r.org AND o.sink=r.sink
         WHERE r.org=?1",
        [org],
        |row| row.get(0),
    )?)
}

pub(crate) fn check_capacity(db: &Connection, org: &str) -> Result<(), StoreError> {
    let max: Option<u32> = db
        .query_row(
            "SELECT max_pending FROM audit_outbox WHERE org=?1",
            [org],
            |row| row.get(0),
        )
        .optional()?;
    let Some(max) = max else {
        return Ok(());
    };
    let floor = protected_floor(db, org)?.ok_or(StoreError::InvalidAuditOutbox)?;
    let exhausted = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM audit WHERE organization_id=?1 AND sequence>?2
         ORDER BY sequence LIMIT 1 OFFSET ?3)",
        params![org, floor, max - 1],
        |row| row.get::<_, bool>(0),
    )?;
    if exhausted {
        return Err(StoreError::AuditCapacity);
    }
    Ok(())
}

fn outbox(db: &Connection, org: &str) -> Result<Option<AuditOutbox>, StoreError> {
    let max_pending = db
        .query_row(
            "SELECT max_pending FROM audit_outbox WHERE org=?1",
            [org],
            |row| row.get(0),
        )
        .optional()?;
    let Some(max_pending) = max_pending else {
        return Ok(None);
    };
    let mut query = db.prepare(
        "SELECT r.sink,COALESCE(o.sequence,0) FROM audit_required_streams r
         LEFT JOIN audit_offsets o ON o.organization_id=r.org AND o.sink=r.sink
         WHERE r.org=?1 ORDER BY r.sink",
    )?;
    let required_streams = query
        .query_map([org], |row| {
            Ok(RequiredStream {
                sink: row.get(0)?,
                through: row.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let floor = required_streams
        .iter()
        .map(|stream| stream.through)
        .min()
        .ok_or(StoreError::InvalidAuditOutbox)?;
    let (pending, oldest_pending): (i64, Option<i64>) = db.query_row(
        "SELECT COUNT(*),MIN(sequence) FROM audit WHERE organization_id=?1 AND sequence>?2",
        params![org, floor],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(Some(AuditOutbox {
        max_pending,
        pending: pending as u64,
        oldest_pending,
        required_streams,
    }))
}

impl Store {
    /// Required sinks can be added, but this API cannot discard their unacknowledged records.
    pub fn configure_audit_outbox(
        &self,
        org: &str,
        max_pending: u32,
        sinks: &[String],
    ) -> Result<AuditOutbox, StoreError> {
        if !valid_id(org)
            || !(1..=MAX_PENDING).contains(&max_pending)
            || sinks.len() > MAX_STREAMS
            || !sinks.iter().all(|sink| valid_id(sink))
        {
            return Err(StoreError::InvalidAuditOutbox);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO audit_outbox (org,max_pending) VALUES (?1,?2)
            ON CONFLICT(org) DO UPDATE SET max_pending=excluded.max_pending",
            params![org, max_pending],
        )?;
        for sink in sinks {
            tx.execute(
                "INSERT OR IGNORE INTO audit_required_streams (org,sink) VALUES (?1,?2)",
                params![org, sink],
            )?;
        }
        let status = outbox(&tx, org)?.ok_or(StoreError::InvalidAuditOutbox)?;
        if status.required_streams.len() > MAX_STREAMS {
            return Err(StoreError::InvalidAuditOutbox);
        }
        tx.commit()?;
        Ok(status)
    }

    pub fn audit_outbox(&self, org: &str) -> Result<Option<AuditOutbox>, StoreError> {
        if !valid_id(org) {
            return Err(StoreError::InvalidAuditOutbox);
        }
        let mut db = self.conn()?;
        let tx = db.transaction()?;
        let status = outbox(&tx, org)?;
        tx.commit()?;
        Ok(status)
    }

    pub(crate) fn lock_audit_delivery(&self, org: &str, sink: &str) -> Result<File, StoreError> {
        if !valid_id(org) || !valid_id(sink) {
            return Err(StoreError::InvalidPaging);
        }
        let db = self.conn()?;
        let path = Path::new(db.path().ok_or(StoreError::StoreUnavailable)?)
            .canonicalize()
            .map_err(|_| StoreError::StoreUnavailable)?;
        drop(db);
        let mut name = path
            .file_name()
            .ok_or(StoreError::StoreUnavailable)?
            .to_owned();
        let mut hash = Sha256::new();
        hash.update(org);
        hash.update([0]);
        hash.update(sink);
        name.push(format!(
            ".audit-{}.lock",
            base16ct::lower::encode_string(&hash.finalize())
        ));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(path.with_file_name(name))
            .map_err(|_| StoreError::StoreUnavailable)?;
        file.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => StoreError::AuditDeliveryBusy,
            TryLockError::Error(_) => StoreError::StoreUnavailable,
        })?;
        Ok(file)
    }
}
