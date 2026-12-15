use crate::{
    store::{Store, StoreError},
    valid_id,
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

const MAX_RETRY_SECONDS: i64 = 900;

#[derive(Debug, Serialize)]
pub struct AuditDeliveryStatus {
    pub sink: String,
    pub through: i64,
    pub pending: i64,
    pub last_attempt: Option<AttemptStatus>,
}

#[derive(Debug, Serialize)]
pub struct AttemptStatus {
    pub state: String,
    pub first_sequence: i64,
    pub last_sequence: i64,
    pub attempted_at: i64,
    pub last_success_at: Option<i64>,
    pub consecutive_failures: u32,
    pub retry_at: Option<i64>,
    pub http_status: Option<u16>,
}

impl Store {
    pub fn audit_delivery_status(
        &self,
        org: &str,
        sink: &str,
    ) -> Result<AuditDeliveryStatus, StoreError> {
        if !valid_id(org) || !valid_id(sink) {
            return Err(StoreError::InvalidPaging);
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let through = tx
            .query_row(
                "SELECT sequence FROM audit_offsets WHERE organization_id=?1 AND sink=?2",
                params![org, sink],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let pending = tx.query_row(
            "SELECT COUNT(*) FROM audit WHERE organization_id=?1 AND sequence>?2",
            params![org, through],
            |row| row.get(0),
        )?;
        let last_attempt = tx.query_row(
            "SELECT state,first_sequence,last_sequence,attempted_at,last_success_at,failures,retry_at,http_status
             FROM audit_delivery_state WHERE org=?1 AND sink=?2",
            params![org,sink], |row| Ok(AttemptStatus {
                state:row.get(0)?, first_sequence:row.get(1)?, last_sequence:row.get(2)?, attempted_at:row.get(3)?,
                last_success_at:row.get(4)?, consecutive_failures:row.get(5)?, retry_at:row.get(6)?, http_status:row.get(7)?,
            }),
        ).optional()?;
        Ok(AuditDeliveryStatus {
            sink: sink.into(),
            through,
            pending,
            last_attempt,
        })
    }

    pub(crate) fn audit_retry_at(&self, org: &str, sink: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT retry_at FROM audit_delivery_state WHERE org=?1 AND sink=?2",
                params![org, sink],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    pub(crate) fn begin_audit_delivery(
        &self,
        org: &str,
        sink: &str,
        first: i64,
        last: i64,
        now: i64,
    ) -> Result<(), StoreError> {
        self.conn()?.execute(
            "INSERT INTO audit_delivery_state(org,sink,state,first_sequence,last_sequence,attempted_at) VALUES(?1,?2,'sending',?3,?4,?5)
             ON CONFLICT(org,sink) DO UPDATE SET state='sending',first_sequence=?3,last_sequence=?4,attempted_at=?5,retry_at=NULL,http_status=NULL",
            params![org,sink,first,last,now],
        )?;
        Ok(())
    }

    pub(crate) fn mark_audit_failure(
        &self,
        org: &str,
        sink: &str,
        failure: AuditFailure,
        now: i64,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let failures: u32 = tx.query_row(
            "SELECT failures FROM audit_delivery_state WHERE org=?1 AND sink=?2",
            params![org, sink],
            |row| row.get(0),
        )?;
        let delay = (5_i64 << failures.min(8))
            .max(failure.retry_after.unwrap_or(0))
            .min(MAX_RETRY_SECONDS);
        tx.execute("UPDATE audit_delivery_state SET state=?3,failures=?4,retry_at=?5,http_status=?6 WHERE org=?1 AND sink=?2",
            params![org,sink,failure.state,failures.saturating_add(1),now.saturating_add(delay),failure.http_status])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn complete_audit_delivery(
        &self,
        org: &str,
        sink: &str,
        sequence: i64,
        now: i64,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::acknowledge_audit_in(&tx, org, sink, sequence)?;
        tx.execute("UPDATE audit_delivery_state SET state='delivered',last_success_at=?3,failures=0,retry_at=NULL,http_status=NULL WHERE org=?1 AND sink=?2",
            params![org,sink,now])?;
        tx.commit()?;
        Ok(())
    }
}

pub(crate) struct AuditFailure {
    pub state: &'static str,
    pub http_status: Option<u16>,
    pub retry_after: Option<i64>,
}
