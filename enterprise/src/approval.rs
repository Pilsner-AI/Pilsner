use crate::{
    gate::{Action, ManagedRequest},
    identity::{digest, token},
    policy::{Decision, valid_resource},
    store::{Store, StoreError},
    valid_id,
};
use rusqlite::{Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_APPROVAL_SECONDS: i64 = 300;
const MAX_PENDING_PER_ORGANIZATION: u32 = 1000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequest {
    pub subject: String,
    pub repository: Option<String>,
    pub action: Action,
    pub resource: String,
}

#[derive(Serialize)]
pub struct GrantedApproval {
    pub token: String,
    pub expires_at: i64,
}

impl ApprovalRequest {
    pub(crate) fn from_managed(request: &ManagedRequest<'_>) -> Self {
        Self {
            subject: request.subject.into(),
            repository: request.repository.map(str::to_owned),
            action: request.action,
            resource: request.resource.into(),
        }
    }

    fn valid(&self) -> bool {
        valid_id(&self.subject)
            && valid_resource(&self.resource)
            && self.repository.as_deref().is_none_or(valid_id)
    }

    fn hash(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        for part in [
            self.subject.as_str(),
            self.repository.as_deref().unwrap_or_default(),
            self.action.as_str(),
            self.resource.as_str(),
        ] {
            hash.update(part.as_bytes());
            hash.update([0]);
        }
        hash.finalize().into()
    }
}

impl Store {
    /// This method belongs to the local administrator boundary, never the managed subject.
    pub fn mint_approval(
        &self,
        org: &str,
        machine: &str,
        scope: &ApprovalRequest,
        seconds: i64,
        now: i64,
    ) -> Result<GrantedApproval, StoreError> {
        if !valid_id(org)
            || !valid_id(machine)
            || !scope.valid()
            || !(1..=MAX_APPROVAL_SECONDS).contains(&seconds)
        {
            return Err(StoreError::InvalidApproval);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut lease_scope = None;
        let (_, policy_revision) = self.with_policy(&tx, org, machine, now, |lease| {
            lease_scope = Some((lease.license_revision, lease.expires_at));
            Decision::Allow
        })?;
        let Some((license_revision, lease_expiry)) = lease_scope else {
            return Err(StoreError::InvalidApproval);
        };
        let expires_at = now.saturating_add(seconds).min(lease_expiry);
        tx.execute(
            "DELETE FROM live_approvals WHERE organization_id=?1 AND expires_at<=?2",
            params![org, now],
        )?;
        let count: u32 = tx.query_row(
            "SELECT count(*) FROM live_approvals WHERE organization_id=?1",
            [org],
            |row| row.get(0),
        )?;
        if count >= MAX_PENDING_PER_ORGANIZATION {
            return Err(StoreError::InvalidApproval);
        }
        let token = token()?;
        tx.execute(
            "INSERT INTO live_approvals (token_hash,organization_id,machine_id,scope_hash,policy_revision,license_revision,expires_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![digest(&token),org,machine,scope.hash(),policy_revision as i64,license_revision as i64,expires_at],
        )?;
        Store::audit(
            &tx,
            now,
            org,
            Some(machine),
            "approval_minted",
            policy_revision,
        )?;
        tx.commit()?;
        Ok(GrantedApproval { token, expires_at })
    }

    pub fn revoke_approvals(&self, org: &str, machine: &str, now: i64) -> Result<u64, StoreError> {
        if !valid_id(org) || !valid_id(machine) {
            return Err(StoreError::InvalidApproval);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.read_license(&tx, org)?
            .filter(|terms| terms.status(org, machine, now).is_enterprise())
            .ok_or(StoreError::EnterpriseInactive)?;
        let count = tx.execute(
            "DELETE FROM live_approvals WHERE organization_id=?1 AND machine_id=?2",
            params![org, machine],
        )?;
        if count > 0 {
            Store::audit(&tx, now, org, Some(machine), "approvals_revoked", 0)?;
        }
        tx.commit()?;
        Ok(count as u64)
    }
}

pub(crate) fn consume_approval(
    tx: &Transaction<'_>,
    org: &str,
    machine: &str,
    scope: &ApprovalRequest,
    revisions: (u64, u64),
    token: &str,
    now: i64,
) -> Result<bool, StoreError> {
    if token.len() != 43 || !valid_id(token) || !scope.valid() {
        return Ok(false);
    }
    let (policy_revision, license_revision) = revisions;
    Ok(tx.execute(
        "DELETE FROM live_approvals WHERE token_hash=?1 AND organization_id=?2 AND machine_id=?3
         AND scope_hash=?4 AND policy_revision=?5 AND license_revision=?6 AND expires_at>?7",
        params![
            digest(token),
            org,
            machine,
            scope.hash(),
            policy_revision as i64,
            license_revision as i64,
            now
        ],
    )? == 1)
}
