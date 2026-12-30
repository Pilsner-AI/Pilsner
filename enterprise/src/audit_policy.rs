use crate::{
    gate::ManagedRequest,
    identity::token,
    store::{Store, StoreError},
    valid_id,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const DAY: i64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuditPolicy {
    pub retention_days: u16,
    pub redact_identifiers: bool,
    pub pseudonymous_context: bool,
}

impl Default for AuditPolicy {
    fn default() -> Self {
        Self {
            retention_days: 90,
            redact_identifiers: false,
            pseudonymous_context: false,
        }
    }
}

impl Store {
    pub fn audit_policy(&self, org: &str) -> Result<AuditPolicy, StoreError> {
        if !valid_id(org) {
            return Err(StoreError::InvalidPaging);
        }
        let db = self.conn()?;
        read_policy(&db, org)
    }

    pub fn set_audit_policy(
        &self,
        org: &str,
        policy: AuditPolicy,
        now: i64,
    ) -> Result<AuditPolicy, StoreError> {
        if !valid_id(org) || !(1..=3650).contains(&policy.retention_days) {
            return Err(StoreError::InvalidPaging);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.require_org(&tx, org, now)?;
        let salt = token()?;
        tx.execute(
            "INSERT INTO audit_policies (org,retention_days,redact_identifiers,pseudonymous_context,salt) VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(org) DO UPDATE SET retention_days=excluded.retention_days,redact_identifiers=excluded.redact_identifiers,
             pseudonymous_context=excluded.pseudonymous_context,
             salt=CASE WHEN excluded.pseudonymous_context AND audit_policies.pseudonymous_context THEN audit_policies.salt ELSE excluded.salt END",
            params![org, policy.retention_days, policy.redact_identifiers, policy.pseudonymous_context, salt],
        )?;
        if policy.redact_identifiers {
            tx.execute(
                "UPDATE audit SET machine_id=NULL WHERE organization_id=?1",
                [org],
            )?;
            tx.execute("DELETE FROM audit_targets WHERE sequence IN (SELECT sequence FROM audit WHERE organization_id=?1)", [org])?;
        }
        if !policy.pseudonymous_context {
            tx.execute("DELETE FROM audit_context WHERE sequence IN (SELECT sequence FROM audit WHERE organization_id=?1)", [org])?;
        }
        prune(&tx, org, policy, now)?;
        Self::audit(&tx, now, org, None, "audit_policy_updated", 0)?;
        tx.commit()?;
        Ok(policy)
    }

    pub fn prune_audit(&self, org: &str, now: i64) -> Result<u64, StoreError> {
        if !valid_id(org) {
            return Err(StoreError::InvalidPaging);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = prune(&tx, org, read_policy(&tx, org)?, now)?;
        tx.commit()?;
        Ok(removed)
    }
}

fn read_policy(db: &Connection, org: &str) -> Result<AuditPolicy, StoreError> {
    Ok(db.query_row(
        "SELECT retention_days,redact_identifiers,pseudonymous_context FROM audit_policies WHERE org=?1", [org],
        |row| Ok(AuditPolicy { retention_days: row.get(0)?, redact_identifiers: row.get(1)?, pseudonymous_context: row.get(2)? }),
    ).optional()?.unwrap_or_default())
}

fn prune(
    tx: &Transaction<'_>,
    org: &str,
    policy: AuditPolicy,
    now: i64,
) -> Result<u64, StoreError> {
    let cutoff = now.saturating_sub(i64::from(policy.retention_days) * DAY);
    let floor = crate::audit_outbox::protected_floor(tx, org)?;
    let eligible = "SELECT a.sequence FROM audit a
        WHERE a.organization_id=?1 AND a.at<?2 AND (?3 IS NULL OR a.sequence<=?3)
        AND NOT EXISTS(
            SELECT 1 FROM audit_holds h WHERE h.org=a.organization_id
            AND h.released_at IS NULL AND h.first_sequence<=a.sequence
            AND (h.last_sequence IS NULL OR a.sequence<=h.last_sequence)
        )";
    for table in ["audit_targets", "audit_decisions", "audit_context"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE sequence IN ({eligible})"),
            params![org, cutoff, floor],
        )?;
    }
    Ok(tx.execute(
        &format!("DELETE FROM audit WHERE sequence IN ({eligible})"),
        params![org, cutoff, floor],
    )? as u64)
}

pub(crate) fn record_context(
    tx: &Transaction<'_>,
    org: &str,
    request: &ManagedRequest<'_>,
    sequence: i64,
) -> Result<(), StoreError> {
    let salt: Option<String> = tx
        .query_row(
            "SELECT salt FROM audit_policies WHERE org=?1 AND pseudonymous_context",
            [org],
            |row| row.get(0),
        )
        .optional()?;
    let Some(salt) = salt else {
        return Ok(());
    };
    let subject = valid_id(request.subject).then(|| fingerprint(&salt, "subject", request.subject));
    let resource = crate::policy::valid_resource(request.resource)
        .then(|| fingerprint(&salt, "resource", request.resource));
    tx.execute("INSERT INTO audit_context (sequence,subject_fingerprint,resource_fingerprint) VALUES (?1,?2,?3)",
        params![sequence,subject,resource])?;
    Ok(())
}

fn fingerprint(salt: &str, domain: &str, text: &str) -> String {
    let mut hash = Sha256::new();
    for part in [salt, domain, text] {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    base16ct::lower::encode_string(&hash.finalize())
}
