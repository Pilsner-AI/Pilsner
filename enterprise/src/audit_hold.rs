use crate::{
    store::{Store, StoreError},
    valid_id,
};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuditHoldRange {
    pub first_sequence: i64,
    pub last_sequence: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AuditHold {
    pub id: String,
    #[serde(flatten)]
    pub range: AuditHoldRange,
    pub placed_at: i64,
    pub released_at: Option<i64>,
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<AuditHold> {
    Ok(AuditHold {
        id: row.get(0)?,
        range: AuditHoldRange {
            first_sequence: row.get(1)?,
            last_sequence: row.get(2)?,
        },
        placed_at: row.get(3)?,
        released_at: row.get(4)?,
    })
}

fn find(db: &Connection, org: &str, id: &str) -> Result<Option<AuditHold>, StoreError> {
    Ok(db
        .query_row(
            "SELECT hold_id,first_sequence,last_sequence,placed_at,released_at
             FROM audit_holds WHERE org=?1 AND hold_id=?2",
            params![org, id],
            from_row,
        )
        .optional()?)
}

fn scope(org: &str, id: &str) -> Result<(), StoreError> {
    if !valid_id(org) || !valid_id(id) {
        return Err(StoreError::InvalidAuditHold);
    }
    Ok(())
}

impl Store {
    pub fn audit_holds(
        &self,
        org: &str,
        after: Option<&str>,
        limit: u32,
    ) -> Result<Vec<AuditHold>, StoreError> {
        if !valid_id(org) || after.is_some_and(|id| !valid_id(id)) || !(1..=100).contains(&limit) {
            return Err(StoreError::InvalidPaging);
        }
        let db = self.conn()?;
        let mut statement = db.prepare(
            "SELECT hold_id,first_sequence,last_sequence,placed_at,released_at
             FROM audit_holds WHERE org=?1 AND hold_id>?2 ORDER BY hold_id LIMIT ?3",
        )?;
        Ok(statement
            .query_map(params![org, after.unwrap_or_default(), limit], from_row)?
            .collect::<Result<_, _>>()?)
    }

    pub fn audit_hold(&self, org: &str, id: &str) -> Result<AuditHold, StoreError> {
        scope(org, id)?;
        let db = self.conn()?;
        find(&db, org, id)?.ok_or(StoreError::AuditHoldNotFound)
    }

    pub fn place_audit_hold(
        &self,
        org: &str,
        id: &str,
        range: AuditHoldRange,
        now: i64,
    ) -> Result<AuditHold, StoreError> {
        scope(org, id)?;
        if range.first_sequence < 1
            || range
                .last_sequence
                .is_some_and(|last| last < range.first_sequence)
        {
            return Err(StoreError::InvalidAuditHold);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = find(&tx, org, id)? {
            if existing.released_at.is_none() && existing.range == range {
                return Ok(existing);
            }
            return Err(StoreError::AuditHoldConflict);
        }
        tx.execute(
            "INSERT INTO audit_holds (org,hold_id,first_sequence,last_sequence,placed_at)
             VALUES (?1,?2,?3,?4,?5)",
            params![org, id, range.first_sequence, range.last_sequence, now],
        )?;
        Self::audit_identity(&tx, now, org, "audit_hold_placed", Some(id), 0)?;
        tx.commit()?;
        Ok(AuditHold {
            id: id.into(),
            range,
            placed_at: now,
            released_at: None,
        })
    }

    pub fn release_audit_hold(
        &self,
        org: &str,
        id: &str,
        now: i64,
    ) -> Result<AuditHold, StoreError> {
        scope(org, id)?;
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut existing = find(&tx, org, id)?.ok_or(StoreError::AuditHoldNotFound)?;
        if existing.released_at.is_some() {
            return Ok(existing);
        }
        tx.execute(
            "UPDATE audit_holds SET released_at=?3 WHERE org=?1 AND hold_id=?2",
            params![org, id, now],
        )?;
        Self::audit_identity(&tx, now, org, "audit_hold_released", Some(id), 0)?;
        tx.commit()?;
        existing.released_at = Some(now);
        Ok(existing)
    }
}
