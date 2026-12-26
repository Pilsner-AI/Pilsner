use crate::{
    LicenseError,
    approval::{ApprovalRequest, consume_approval},
    gate::{ManagedRequest, PolicyReason},
    license::{LicenseReason, LicenseStatus, LicenseTerms, LicenseVerifier},
    policy::{Decision, PolicyLease, PolicyVerifier},
    valid_id,
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use thiserror::Error;

const LICENSE_CACHE_ENTRIES: usize = 8;

struct VerifiedLicense {
    envelope: String,
    terms: Arc<LicenseTerms>,
}

pub struct Store {
    db: Mutex<Connection>,
    directory_writes: Mutex<()>,
    pub(crate) license: LicenseVerifier,
    verified_licenses: Mutex<VecDeque<VerifiedLicense>>,
    pub(crate) policy: PolicyVerifier,
}

pub(crate) enum EffectivePolicy {
    Inactive(LicenseStatus),
    Unavailable {
        license: LicenseStatus,
        policy_revision: Option<u64>,
        reason: PolicyReason,
    },
    Active(LicenseStatus, PolicyLease),
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error(transparent)]
    Signature(#[from] LicenseError),
    #[error("database error")]
    Database(#[from] rusqlite::Error),
    #[error("store lock unavailable")]
    StoreUnavailable,
    #[error("wrong organization or machine")]
    WrongScope,
    #[error("stale or conflicting revision")]
    RevisionConflict,
    #[error("license identity changed")]
    LicenseIdentityChanged,
    #[error("license revision cannot reinstate a terminally revoked license")]
    Revoked,
    #[error("enterprise license is not active for this machine")]
    EnterpriseInactive,
    #[error("policy lease exceeds license bounds or is not in effect")]
    LeaseOutOfBounds,
    #[error("invalid paging request")]
    InvalidPaging,
    #[error(
        "audit outbox capacity exhausted; drain a required stream or raise its organization limit"
    )]
    AuditCapacity,
    #[error("invalid audit outbox configuration")]
    InvalidAuditOutbox,
    #[error("invalid audit hold")]
    InvalidAuditHold,
    #[error("audit hold not found")]
    AuditHoldNotFound,
    #[error("audit hold ID is already used with different bounds or has been released")]
    AuditHoldConflict,
    #[error("another process is delivering this audit stream")]
    AuditDeliveryBusy,
    #[error("invalid, expired or already consumed machine enrollment")]
    InvalidEnrollment,
    #[error("machine already enrolled")]
    MachineAlreadyEnrolled,
    #[error("invalid, expired or already used machine policy proof")]
    InvalidMachineProof,
    #[error("invalid identity data or challenge")]
    InvalidIdentity,
    #[error("identity resource not found")]
    IdentityNotFound,
    #[error("identity resource conflict")]
    IdentityConflict,
    #[error("live approval is invalid or unavailable")]
    InvalidApproval,
    #[error("managed operation denied by policy")]
    PolicyDenied,
    #[error("invalid policy simulation context")]
    InvalidSimulation,
    #[error("invalid policy rollout request")]
    InvalidRollout,
    #[error("draft simulation requires an enrolled machine with an active signed policy")]
    DraftTargetUnavailable,
    #[error("managed hook is invalid or unavailable")]
    InvalidHook,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AuditEvent {
    pub sequence: i64,
    pub at: i64,
    pub organization_id: String,
    pub machine_id: Option<String>,
    pub kind: String,
    pub revision: u64,
    pub object_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_fingerprint: Option<String>,
}

impl Store {
    pub fn open(
        path: impl AsRef<Path>,
        license: LicenseVerifier,
        policy: PolicyVerifier,
    ) -> Result<Self, StoreError> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA foreign_keys = ON;",
        )?;
        // Schema creation and legacy cursor migration must succeed together.
        // Keep FULL durability without a separate commit for every table.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let has_policy_history: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='policy_history')",
            [], |row| row.get(0),
        )?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS licenses (
                organization_id TEXT PRIMARY KEY NOT NULL,
                signed TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS policies (
                organization_id TEXT NOT NULL,
                machine_id TEXT NOT NULL,
                signed TEXT NOT NULL,
                PRIMARY KEY (organization_id, machine_id)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS policy_history (
                organization_id TEXT NOT NULL,
                machine_id TEXT NOT NULL,
                revision INTEGER NOT NULL CHECK (revision > 0),
                license_revision INTEGER NOT NULL,
                issued_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL,
                installed_at INTEGER,
                rule_count INTEGER NOT NULL,
                restriction_count INTEGER NOT NULL,
                restored_from INTEGER,
                restore_expected_revision INTEGER,
                signed TEXT NOT NULL,
                PRIMARY KEY (organization_id,machine_id,revision)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS live_approvals (
                token_hash BLOB PRIMARY KEY, organization_id TEXT NOT NULL,
                machine_id TEXT NOT NULL, scope_hash BLOB NOT NULL,
                policy_revision INTEGER NOT NULL, license_revision INTEGER NOT NULL,
                expires_at INTEGER NOT NULL
             ) STRICT;
             CREATE INDEX IF NOT EXISTS approvals_by_org ON live_approvals (organization_id,expires_at);
             CREATE TABLE IF NOT EXISTS managed_hooks (
                org TEXT NOT NULL, machine TEXT NOT NULL, repository TEXT NOT NULL, id TEXT NOT NULL,
                revision INTEGER NOT NULL, signed TEXT NOT NULL, wasm BLOB NOT NULL,
                PRIMARY KEY (org,machine,repository,id)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS enrollment (
                organization_id TEXT NOT NULL,
                machine_id TEXT NOT NULL,
                digest BLOB NOT NULL,
                expires_at INTEGER NOT NULL,
                PRIMARY KEY (organization_id, machine_id)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS machines (
                organization_id TEXT NOT NULL,
                machine_id TEXT NOT NULL,
                public_key TEXT NOT NULL,
                enrolled_at INTEGER NOT NULL,
                PRIMARY KEY (organization_id, machine_id)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS machine_groups (
                organization_id TEXT NOT NULL,
                group_id TEXT NOT NULL,
                revision INTEGER NOT NULL CHECK (revision > 0),
                license_revision INTEGER NOT NULL CHECK (license_revision > 0),
                member_count INTEGER NOT NULL CHECK (member_count BETWEEN 0 AND 100),
                PRIMARY KEY (organization_id, group_id)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS machine_group_members (
                organization_id TEXT NOT NULL,
                group_id TEXT NOT NULL,
                machine_id TEXT NOT NULL,
                PRIMARY KEY (organization_id, group_id, machine_id),
                FOREIGN KEY (organization_id, group_id)
                    REFERENCES machine_groups(organization_id, group_id) ON DELETE CASCADE,
                FOREIGN KEY (organization_id, machine_id)
                    REFERENCES machines(organization_id, machine_id) ON DELETE CASCADE
             ) STRICT;
             CREATE INDEX IF NOT EXISTS machine_group_members_by_machine
                 ON machine_group_members (organization_id, machine_id);
             CREATE TABLE IF NOT EXISTS machine_policy_fetches (
                organization_id TEXT NOT NULL,
                machine_id TEXT NOT NULL,
                fetched_at INTEGER NOT NULL,
                license_revision INTEGER NOT NULL CHECK (license_revision > 0),
                policy_revision INTEGER CHECK (policy_revision > 0),
                PRIMARY KEY (organization_id, machine_id),
                FOREIGN KEY (organization_id, machine_id)
                    REFERENCES machines(organization_id, machine_id) ON DELETE CASCADE
             ) STRICT;
             CREATE TABLE IF NOT EXISTS policy_proofs (
                org TEXT NOT NULL, machine TEXT NOT NULL, nonce TEXT NOT NULL,
                expires_at INTEGER NOT NULL,
                PRIMARY KEY (org,machine,nonce)
             ) STRICT;
             CREATE INDEX IF NOT EXISTS policy_proofs_expiry ON policy_proofs (expires_at);
             CREATE TABLE IF NOT EXISTS audit (
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                at INTEGER NOT NULL,
                organization_id TEXT NOT NULL,
                machine_id TEXT,
                kind TEXT NOT NULL,
                revision INTEGER NOT NULL CHECK (revision >= 0)
             ) STRICT;
             CREATE INDEX IF NOT EXISTS audit_by_org ON audit (organization_id, sequence);
             CREATE TABLE IF NOT EXISTS audit_targets (
                sequence INTEGER PRIMARY KEY REFERENCES audit(sequence),
                object_id TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS audit_decisions (
                sequence INTEGER PRIMARY KEY REFERENCES audit(sequence),
                action TEXT NOT NULL, decision TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS audit_offsets (
                organization_id TEXT NOT NULL, sink TEXT NOT NULL,
                sequence INTEGER NOT NULL,
                PRIMARY KEY (organization_id, sink)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS audit_delivery_state (
                org TEXT NOT NULL, sink TEXT NOT NULL, state TEXT NOT NULL,
                first_sequence INTEGER NOT NULL, last_sequence INTEGER NOT NULL,
                attempted_at INTEGER NOT NULL, last_success_at INTEGER,
                failures INTEGER NOT NULL DEFAULT 0, retry_at INTEGER, http_status INTEGER,
                PRIMARY KEY (org,sink)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS audit_outbox (
                org TEXT PRIMARY KEY, max_pending INTEGER NOT NULL CHECK (max_pending > 0)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS audit_required_streams (
                org TEXT NOT NULL REFERENCES audit_outbox(org), sink TEXT NOT NULL,
                PRIMARY KEY (org,sink)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS audit_policies (
                org TEXT PRIMARY KEY, retention_days INTEGER NOT NULL, redact_identifiers INTEGER NOT NULL,
                pseudonymous_context INTEGER NOT NULL, salt TEXT NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS audit_holds (
                org TEXT NOT NULL, hold_id TEXT NOT NULL,
                first_sequence INTEGER NOT NULL CHECK (first_sequence > 0),
                last_sequence INTEGER CHECK (last_sequence >= first_sequence),
                placed_at INTEGER NOT NULL, released_at INTEGER,
                PRIMARY KEY (org,hold_id)
             ) STRICT;
             CREATE INDEX IF NOT EXISTS active_audit_holds
                 ON audit_holds (org,first_sequence,last_sequence) WHERE released_at IS NULL;
             CREATE TRIGGER IF NOT EXISTS audit_hold_delete_guard
             BEFORE DELETE ON audit
             WHEN EXISTS (
                SELECT 1 FROM audit_holds h WHERE h.org=OLD.organization_id
                AND h.released_at IS NULL AND h.first_sequence<=OLD.sequence
                AND (h.last_sequence IS NULL OR OLD.sequence<=h.last_sequence)
             )
             BEGIN SELECT RAISE(ABORT, 'audit record is held'); END;
             CREATE TABLE IF NOT EXISTS audit_context (
                sequence INTEGER PRIMARY KEY REFERENCES audit(sequence),
                subject_fingerprint TEXT, resource_fingerprint TEXT
             ) STRICT;
             CREATE TABLE IF NOT EXISTS directory_users (
                org TEXT NOT NULL, id TEXT NOT NULL, user_name TEXT NOT NULL COLLATE NOCASE,
                display_name TEXT, external_id TEXT, active INTEGER NOT NULL CHECK (active IN (0,1)),
                PRIMARY KEY (org,id), UNIQUE (org,user_name), UNIQUE (org,external_id)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS directory_groups (
                org TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL COLLATE NOCASE, external_id TEXT,
                PRIMARY KEY (org,id), UNIQUE (org,name), UNIQUE (org,external_id)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS directory_members (
                org TEXT NOT NULL, group_id TEXT NOT NULL, user_id TEXT NOT NULL,
                PRIMARY KEY (org,group_id,user_id),
                FOREIGN KEY (org,group_id) REFERENCES directory_groups(org,id) ON DELETE CASCADE,
                FOREIGN KEY (org,user_id) REFERENCES directory_users(org,id) ON DELETE CASCADE
             ) STRICT;
             CREATE INDEX IF NOT EXISTS members_by_user ON directory_members (org,user_id);
             CREATE TABLE IF NOT EXISTS identity_links (
                org TEXT NOT NULL, provider TEXT NOT NULL, subject TEXT NOT NULL, user_id TEXT NOT NULL,
                PRIMARY KEY (org,provider,subject), UNIQUE (org,provider,user_id),
                FOREIGN KEY (org,user_id) REFERENCES directory_users(org,id) ON DELETE CASCADE
             ) STRICT;
             CREATE TABLE IF NOT EXISTS identity_sessions (
                org TEXT NOT NULL, user_id TEXT NOT NULL, token_hash BLOB NOT NULL, expires_at INTEGER NOT NULL,
                PRIMARY KEY (org,token_hash),
                FOREIGN KEY (org,user_id) REFERENCES directory_users(org,id) ON DELETE CASCADE
             ) STRICT;
             CREATE INDEX IF NOT EXISTS sessions_by_user ON identity_sessions (org,user_id);
             CREATE TABLE IF NOT EXISTS identity_challenges (
                org TEXT NOT NULL, provider TEXT NOT NULL, state_hash BLOB NOT NULL, nonce TEXT NOT NULL,
                code_verifier TEXT NOT NULL, expires_at INTEGER NOT NULL,
                PRIMARY KEY (org,provider,state_hash)
             ) STRICT;",
        )?;
        let legacy: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='audit_checkpoints')", [], |row| row.get(0))?;
        if legacy {
            tx.execute_batch("INSERT OR IGNORE INTO audit_offsets SELECT organization_id,sink,sequence FROM audit_checkpoints;
                DROP TABLE audit_checkpoints;")?;
        }
        if !has_policy_history {
            crate::fleet::backfill_policy_history(&tx, &policy)?;
        }
        tx.commit()?;
        Ok(Self::from_connection(db, license, policy))
    }

    pub fn open_read_only(
        path: impl AsRef<Path>,
        license: LicenseVerifier,
        policy: PolicyVerifier,
    ) -> Result<Self, StoreError> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(5))?;
        Ok(Self::from_connection(db, license, policy))
    }

    fn from_connection(db: Connection, license: LicenseVerifier, policy: PolicyVerifier) -> Self {
        Self {
            db: Mutex::new(db),
            directory_writes: Mutex::new(()),
            license,
            verified_licenses: Mutex::new(VecDeque::new()),
            policy,
        }
    }

    pub(crate) fn conn(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.db.lock().map_err(|_| StoreError::StoreUnavailable)
    }

    pub(crate) fn identity_write<T>(
        &self,
        update: impl FnOnce(&Self) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let _guard = self
            .directory_writes
            .lock()
            .map_err(|_| StoreError::StoreUnavailable)?;
        update(self)
    }

    pub(crate) fn read_license(
        &self,
        conn: &Connection,
        org_id: &str,
    ) -> Result<Option<Arc<LicenseTerms>>, StoreError> {
        let signed: Option<String> = conn
            .prepare_cached("SELECT signed FROM licenses WHERE organization_id = ?1")?
            .query_row([org_id], |row| row.get(0))
            .optional()?;
        let Some(envelope) = signed else {
            return Ok(None);
        };
        // The database snapshot selects the envelope on every read. The cache
        // skips signature/JSON work only for identical bytes with the same scope.
        let mut verified = self
            .verified_licenses
            .lock()
            .map_err(|_| StoreError::StoreUnavailable)?;
        if let Some(index) = verified.iter().position(|cached| {
            cached.terms.organization_id == org_id && cached.envelope == envelope
        }) {
            let entry = verified.remove(index).expect("index found in cache");
            let terms = entry.terms.clone();
            verified.push_front(entry);
            return Ok(Some(terms));
        }
        let terms = self.license.verify(&envelope)?;
        if terms.organization_id != org_id {
            return Err(StoreError::WrongScope);
        }
        let terms = Arc::new(terms);
        verified.push_front(VerifiedLicense {
            envelope,
            terms: terms.clone(),
        });
        verified.truncate(LICENSE_CACHE_ENTRIES);
        Ok(Some(terms))
    }

    pub(crate) fn read_policy(
        &self,
        conn: &Connection,
        org_id: &str,
        machine_id: &str,
    ) -> Result<Option<PolicyLease>, StoreError> {
        let signed: Option<String> = conn
            .query_row(
                "SELECT signed FROM policies WHERE organization_id = ?1 AND machine_id = ?2",
                [org_id, machine_id],
                |row| row.get(0),
            )
            .optional()?;
        signed
            .map(|value| {
                let terms = self.policy.verify(&value)?;
                if terms.organization_id != org_id || terms.machine_id != machine_id {
                    return Err(StoreError::WrongScope);
                }
                Ok(terms)
            })
            .transpose()
    }

    /// Install terms without exposing state for any other organization.
    pub fn install_license(
        &self,
        org_id: &str,
        signed: &str,
        now: i64,
    ) -> Result<LicenseTerms, StoreError> {
        let incoming = self.license.verify(signed)?;
        if incoming.organization_id != org_id {
            return Err(StoreError::WrongScope);
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.install_license_in(&tx, org_id, signed, &incoming, now)?;
        tx.commit()?;
        Ok(incoming)
    }

    pub(crate) fn install_license_in(
        &self,
        tx: &Transaction<'_>,
        org_id: &str,
        signed: &str,
        incoming: &LicenseTerms,
        now: i64,
    ) -> Result<(), StoreError> {
        if incoming.organization_id != org_id {
            return Err(StoreError::WrongScope);
        }
        if let Some(current) = self.read_license(tx, org_id)? {
            if current.license_id != incoming.license_id {
                return Err(StoreError::LicenseIdentityChanged);
            }
            if incoming == current.as_ref() {
                return Ok(());
            }
            if incoming.revision <= current.revision {
                return Err(StoreError::RevisionConflict);
            }
            if current.revoked && !incoming.revoked {
                return Err(StoreError::Revoked);
            }
            if incoming.revoked || current.expires_at <= now {
                tx.execute("DELETE FROM identity_sessions WHERE org = ?1", [org_id])?;
                tx.execute("DELETE FROM identity_challenges WHERE org = ?1", [org_id])?;
            }
            for removed in current.machine_ids.difference(&incoming.machine_ids) {
                tx.execute(
                    "DELETE FROM enrollment WHERE organization_id = ?1 AND machine_id = ?2",
                    params![org_id, removed],
                )?;
                tx.execute(
                    "DELETE FROM machines WHERE organization_id = ?1 AND machine_id = ?2",
                    params![org_id, removed],
                )?;
                Self::audit(
                    tx,
                    now,
                    org_id,
                    Some(removed),
                    "machine_slot_removed",
                    incoming.revision,
                )?;
            }
        }
        tx.execute(
            "INSERT INTO licenses (organization_id, signed) VALUES (?1, ?2)
             ON CONFLICT (organization_id) DO UPDATE SET signed = excluded.signed",
            params![org_id, signed],
        )?;
        let kind = if incoming.revoked {
            "license_revoked"
        } else {
            "license_installed"
        };
        Self::audit(tx, now, org_id, None, kind, incoming.revision)?;
        Ok(())
    }

    /// Check the installed revision, using the caller's current UTC Unix seconds.
    /// Database errors are unavailable to the caller and must not confer Enterprise access.
    pub fn license_status(
        &self,
        org_id: &str,
        machine_id: &str,
        now: i64,
    ) -> Result<LicenseStatus, StoreError> {
        let conn = self.conn()?;
        Ok(match self.read_license(&conn, org_id) {
            Ok(Some(terms)) => terms.status(org_id, machine_id, now),
            Ok(None) => LicenseStatus::community(LicenseReason::Missing),
            Err(StoreError::Signature(_) | StoreError::WrongScope) => {
                LicenseStatus::community(LicenseReason::Invalid)
            }
            Err(error) => return Err(error),
        })
    }

    pub fn install_policy(
        &self,
        org_id: &str,
        machine_id: &str,
        signed: &str,
        now: i64,
    ) -> Result<PolicyLease, StoreError> {
        let incoming = self.policy.verify(signed)?;
        if incoming.organization_id != org_id || incoming.machine_id != machine_id {
            return Err(StoreError::WrongScope);
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(license) = self.read_license(&tx, org_id)? else {
            return Err(StoreError::EnterpriseInactive);
        };
        self.install_policy_in(&tx, signed, &incoming, &license, now)?;
        tx.commit()?;
        Ok(incoming)
    }

    pub(crate) fn install_policy_in(
        &self,
        tx: &Transaction<'_>,
        signed: &str,
        incoming: &PolicyLease,
        license: &LicenseTerms,
        now: i64,
    ) -> Result<bool, StoreError> {
        let org_id = incoming.organization_id.as_str();
        let machine_id = incoming.machine_id.as_str();
        if !license.status(org_id, machine_id, now).is_enterprise() {
            return Err(StoreError::EnterpriseInactive);
        }
        if !lease_matches_license(incoming, license, now) {
            return Err(StoreError::LeaseOutOfBounds);
        }
        if let Some(current) = self.read_policy(tx, org_id, machine_id)? {
            if &current == incoming {
                return Ok(false);
            }
            if incoming.revision <= current.revision {
                return Err(StoreError::RevisionConflict);
            }
        }
        tx.execute(
            "INSERT INTO policies (organization_id, machine_id, signed) VALUES (?1, ?2, ?3)
             ON CONFLICT (organization_id, machine_id) DO UPDATE SET signed = excluded.signed",
            params![org_id, machine_id, signed],
        )?;
        crate::fleet::record_policy_history(tx, incoming, signed, Some(now))?;
        Self::audit(
            tx,
            now,
            org_id,
            Some(machine_id),
            "policy_installed",
            incoming.revision,
        )?;
        Ok(true)
    }

    /// Enterprise policy only. The caller must authenticate local owner recovery independently.
    pub fn evaluate(
        &self,
        org_id: &str,
        machine_id: &str,
        subject: &str,
        action: &str,
        resource: &str,
        now: i64,
    ) -> Result<Decision, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let (decision, _) = self.with_policy(&tx, org_id, machine_id, now, |lease| {
            lease.decision(subject, action, resource)
        })?;
        Ok(decision)
    }

    pub fn evaluate_managed(
        &self,
        org_id: &str,
        machine_id: &str,
        request: &ManagedRequest<'_>,
        now: i64,
    ) -> Result<Decision, StoreError> {
        self.evaluate_managed_with_approval(org_id, machine_id, request, None, now)
    }

    pub fn evaluate_managed_with_approval(
        &self,
        org_id: &str,
        machine_id: &str,
        request: &ManagedRequest<'_>,
        approval: Option<&str>,
        now: i64,
    ) -> Result<Decision, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let decision = self.authorize_managed(&tx, org_id, machine_id, request, approval, now)?;
        tx.commit()?;
        Ok(decision)
    }

    pub(crate) fn authorize_managed(
        &self,
        tx: &Transaction<'_>,
        org_id: &str,
        machine_id: &str,
        request: &ManagedRequest<'_>,
        approval: Option<&str>,
        now: i64,
    ) -> Result<Decision, StoreError> {
        let mut license_revision = 0;
        let (mut decision, revision) = self.with_policy(tx, org_id, machine_id, now, |lease| {
            license_revision = lease.license_revision;
            lease.managed_decision(request)
        })?;
        let granted = if decision == Decision::LiveApprovalRequired
            && let Some(token) = approval
        {
            let scope = ApprovalRequest::from_managed(request);
            consume_approval(
                tx,
                org_id,
                machine_id,
                &scope,
                (revision, license_revision),
                token,
                now,
            )?
        } else {
            false
        };
        if granted {
            decision = Decision::Allow;
        }
        if decision != Decision::Community {
            Self::audit(
                tx,
                now,
                org_id,
                Some(machine_id),
                "managed_decision",
                revision,
            )?;
            tx.execute(
                "INSERT INTO audit_decisions (sequence, action, decision) VALUES (?1, ?2, ?3)",
                params![
                    tx.last_insert_rowid(),
                    request.action.as_str(),
                    if granted {
                        "approved_live"
                    } else {
                        decision.as_str()
                    }
                ],
            )?;
            crate::audit_policy::record_context(tx, org_id, request, tx.last_insert_rowid())?;
        }
        Ok(decision)
    }

    pub(crate) fn with_policy(
        &self,
        tx: &Transaction<'_>,
        org_id: &str,
        machine_id: &str,
        now: i64,
        evaluate: impl FnOnce(&PolicyLease) -> Decision,
    ) -> Result<(Decision, u64), StoreError> {
        Ok(match self.effective_policy(tx, org_id, machine_id, now)? {
            EffectivePolicy::Inactive(_) => (Decision::Community, 0),
            EffectivePolicy::Unavailable { .. } => (Decision::LeaseUnavailable, 0),
            EffectivePolicy::Active(_, lease) => (evaluate(&lease), lease.revision),
        })
    }

    pub(crate) fn effective_policy(
        &self,
        tx: &Transaction<'_>,
        org_id: &str,
        machine_id: &str,
        now: i64,
    ) -> Result<EffectivePolicy, StoreError> {
        let Some(terms) = self.read_license(tx, org_id)? else {
            return Ok(EffectivePolicy::Inactive(LicenseStatus::community(
                LicenseReason::Missing,
            )));
        };
        let license = terms.status(org_id, machine_id, now);
        if !license.is_enterprise() {
            return Ok(EffectivePolicy::Inactive(license));
        }
        let unavailable = |reason, policy_revision| EffectivePolicy::Unavailable {
            license,
            policy_revision,
            reason,
        };
        let lease = match self.read_policy(tx, org_id, machine_id) {
            Ok(Some(lease)) => lease,
            Ok(None) => return Ok(unavailable(PolicyReason::LeaseMissing, None)),
            Err(StoreError::Signature(_) | StoreError::WrongScope) => {
                return Ok(unavailable(PolicyReason::LeaseInvalid, None));
            }
            Err(error) => return Err(error),
        };
        if let Some(reason) = lease_issue(&lease, &terms, now) {
            return Ok(unavailable(reason, Some(lease.revision)));
        }
        Ok(EffectivePolicy::Active(license, lease))
    }

    pub(crate) fn audit(
        tx: &Transaction<'_>,
        now: i64,
        org_id: &str,
        machine: Option<&str>,
        kind: &str,
        revision: u64,
    ) -> Result<(), StoreError> {
        crate::audit_outbox::check_capacity(tx, org_id)?;
        tx.execute(
            "INSERT INTO audit (at, organization_id, machine_id, kind, revision)
             VALUES (?1, ?2, CASE WHEN EXISTS(SELECT 1 FROM audit_policies WHERE org=?2 AND redact_identifiers) THEN NULL ELSE ?3 END, ?4, ?5)",
            params![now, org_id, machine, kind, revision as i64],
        )?;
        Ok(())
    }

    pub(crate) fn audit_identity(
        tx: &Transaction<'_>,
        now: i64,
        org: &str,
        kind: &str,
        object_id: Option<&str>,
        revision: u64,
    ) -> Result<(), StoreError> {
        Self::audit(tx, now, org, None, kind, revision)?;
        if let Some(object_id) = object_id {
            tx.execute(
                "INSERT INTO audit_targets (sequence, object_id)
                 SELECT ?1, ?2 WHERE NOT EXISTS(SELECT 1 FROM audit_policies WHERE org=?3 AND redact_identifiers)",
                params![tx.last_insert_rowid(), object_id, org],
            )?;
        }
        Ok(())
    }

    pub fn audit_events(
        &self,
        org_id: &str,
        after: i64,
        limit: u32,
    ) -> Result<Vec<AuditEvent>, StoreError> {
        if !valid_id(org_id) || after < 0 || !(1..=1000).contains(&limit) {
            return Err(StoreError::InvalidPaging);
        }
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT a.sequence, a.at, a.organization_id, a.machine_id, a.kind, a.revision,
                    t.object_id, d.action, d.decision, c.subject_fingerprint, c.resource_fingerprint
             FROM audit a LEFT JOIN audit_targets t ON t.sequence = a.sequence
             LEFT JOIN audit_decisions d ON d.sequence = a.sequence
             LEFT JOIN audit_context c ON c.sequence = a.sequence
             WHERE a.organization_id = ?1 AND a.sequence > ?2
             ORDER BY a.sequence LIMIT ?3",
        )?;
        let items = stmt.query_map(params![org_id, after, limit], |row| {
            Ok(AuditEvent {
                sequence: row.get(0)?,
                at: row.get(1)?,
                organization_id: row.get(2)?,
                machine_id: row.get(3)?,
                kind: row.get(4)?,
                revision: row.get::<_, i64>(5)? as u64,
                object_id: row.get(6)?,
                action: row.get(7)?,
                decision: row.get(8)?,
                subject_fingerprint: row.get(9)?,
                resource_fingerprint: row.get(10)?,
            })
        })?;
        Ok(items.collect::<Result<_, _>>()?)
    }

    pub(crate) fn audit_checkpoint(&self, org: &str, sink: &str) -> Result<i64, StoreError> {
        if !valid_id(org) || !valid_id(sink) {
            return Err(StoreError::InvalidPaging);
        }
        Ok(self
            .conn()?
            .query_row(
                "SELECT sequence FROM audit_offsets WHERE organization_id=?1 AND sink=?2",
                params![org, sink],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    pub(crate) fn acknowledge_audit_in(
        db: &Connection,
        org: &str,
        sink: &str,
        sequence: i64,
    ) -> Result<(), StoreError> {
        let rows = db.execute(
            "INSERT INTO audit_offsets (organization_id, sink, sequence)
             SELECT organization_id, ?2, sequence FROM audit WHERE organization_id=?1 AND sequence=?3
             ON CONFLICT (organization_id, sink) DO UPDATE
             SET sequence=max(excluded.sequence, audit_offsets.sequence)",
            params![org, sink, sequence],
        )?;
        if rows == 1 {
            Ok(())
        } else {
            Err(StoreError::InvalidPaging)
        }
    }

    #[cfg(test)]
    pub(crate) fn acknowledge_audit(
        &self,
        org: &str,
        sink: &str,
        sequence: i64,
    ) -> Result<(), StoreError> {
        let db = self.conn()?;
        Self::acknowledge_audit_in(&db, org, sink, sequence)
    }
}

pub(crate) fn lease_matches_license(lease: &PolicyLease, license: &LicenseTerms, now: i64) -> bool {
    lease_issue(lease, license, now).is_none()
}

fn lease_issue(lease: &PolicyLease, license: &LicenseTerms, now: i64) -> Option<PolicyReason> {
    if lease.license_id != license.license_id
        || lease.license_revision != license.revision
        || lease.issued_at < license.not_before
        || lease.expires_at > license.expires_at
    {
        Some(PolicyReason::LeaseMisaligned)
    } else if now < lease.issued_at {
        Some(PolicyReason::LeaseNotYetEffective)
    } else if now >= lease.expires_at {
        Some(PolicyReason::LeaseExpired)
    } else {
        None
    }
}
