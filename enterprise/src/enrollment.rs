use crate::{
    http::hex32,
    store::{Store, StoreError},
    valid_id,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_ENROLLMENT_SECONDS: i64 = 15 * 60;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollmentProof {
    pub token: String,
    pub public_key: String,
    pub signature: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MachineIdentity {
    pub organization_id: String,
    pub machine_id: String,
    pub public_key: String,
    pub enrolled_at: i64,
}

/// A machine signs this proof with the private key it will retain locally.
pub fn enrollment_message(
    organization_id: &str,
    machine_id: &str,
    token: &str,
    public_key: &[u8; 32],
) -> Result<Vec<u8>, StoreError> {
    if !valid_id(organization_id)
        || !valid_id(machine_id)
        || !URL_SAFE_NO_PAD
            .decode(token)
            .is_ok_and(|bytes| bytes.len() == 32)
    {
        return Err(StoreError::InvalidEnrollment);
    }
    let mut bytes = b"pilsner-enterprise/machine-enrollment/v1\0".to_vec();
    for part in [organization_id, machine_id, token] {
        bytes.extend_from_slice(part.as_bytes());
        bytes.push(0);
    }
    bytes.extend_from_slice(public_key);
    Ok(bytes)
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

impl Store {
    /// Mint a short-lived, one-time challenge for a paid machine slot.
    /// Return the token once; the database stores only its digest.
    pub fn mint_enrollment(
        &self,
        org: &str,
        machine: &str,
        seconds: i64,
        now: i64,
    ) -> Result<String, StoreError> {
        if !valid_id(org) || !valid_id(machine) || !(1..=MAX_ENROLLMENT_SECONDS).contains(&seconds)
        {
            return Err(StoreError::InvalidEnrollment);
        }
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).map_err(|_| StoreError::StoreUnavailable)?;
        let token = URL_SAFE_NO_PAD.encode(random);
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let terms = self
            .read_license(&tx, org)?
            .ok_or(StoreError::EnterpriseInactive)?;
        if !terms.status(org, machine, now).is_enterprise() {
            return Err(StoreError::EnterpriseInactive);
        }
        if tx
            .query_row(
                "SELECT 1 FROM machines WHERE organization_id = ?1 AND machine_id = ?2",
                params![org, machine],
                |_| Ok(()),
            )
            .optional()?
            .is_some()
        {
            return Err(StoreError::MachineAlreadyEnrolled);
        }
        tx.execute(
            "INSERT INTO enrollment (organization_id, machine_id, digest, expires_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (organization_id, machine_id) DO UPDATE SET
                  digest = excluded.digest, expires_at = excluded.expires_at",
            params![org, machine, digest(&token), now.saturating_add(seconds).min(terms.expires_at)],
        )?;
        Self::audit(
            &tx,
            now,
            org,
            Some(machine),
            "machine_enrollment_created",
            terms.revision,
        )?;
        tx.commit()?;
        Ok(token)
    }

    pub fn complete_enrollment(
        &self,
        org: &str,
        machine: &str,
        proof: &EnrollmentProof,
        now: i64,
    ) -> Result<MachineIdentity, StoreError> {
        let bytes = hex32(&proof.public_key).map_err(|_| StoreError::InvalidEnrollment)?;
        let public_key =
            VerifyingKey::from_bytes(&bytes).map_err(|_| StoreError::InvalidEnrollment)?;
        let signature = URL_SAFE_NO_PAD
            .decode(&proof.signature)
            .map_err(|_| StoreError::InvalidEnrollment)?;
        let signature =
            Signature::from_slice(&signature).map_err(|_| StoreError::InvalidEnrollment)?;
        if public_key.is_weak()
            || public_key
                .verify_strict(
                    &enrollment_message(org, machine, &proof.token, &bytes)?,
                    &signature,
                )
                .is_err()
        {
            return Err(StoreError::InvalidEnrollment);
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let terms = self
            .read_license(&tx, org)?
            .ok_or(StoreError::InvalidEnrollment)?;
        if !terms.status(org, machine, now).is_enterprise() {
            return Err(StoreError::InvalidEnrollment);
        }
        let changed = tx.execute(
            "DELETE FROM enrollment WHERE organization_id = ?1 AND machine_id = ?2
              AND digest = ?3 AND expires_at > ?4",
            params![org, machine, digest(&proof.token), now],
        )?;
        if changed != 1 {
            return Err(StoreError::InvalidEnrollment);
        }
        let identity = MachineIdentity {
            organization_id: org.into(),
            machine_id: machine.into(),
            public_key: proof.public_key.to_ascii_lowercase(),
            enrolled_at: now,
        };
        tx.execute(
            "INSERT INTO machines (organization_id, machine_id, public_key, enrolled_at) VALUES (?1, ?2, ?3, ?4)",
            params![org, machine, identity.public_key, now],
        )?;
        Self::audit(
            &tx,
            now,
            org,
            Some(machine),
            "machine_enrolled",
            terms.revision,
        )?;
        tx.commit()?;
        Ok(identity)
    }

    pub fn machine_identity(
        &self,
        org: &str,
        machine: &str,
        now: i64,
    ) -> Result<Option<MachineIdentity>, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let Some(terms) = self.read_license(&tx, org)? else {
            return Ok(None);
        };
        if !terms.status(org, machine, now).is_enterprise() {
            return Ok(None);
        }
        Ok(tx.query_row(
            "SELECT public_key, enrolled_at FROM machines WHERE organization_id = ?1 AND machine_id = ?2",
            params![org, machine],
            |row| Ok(MachineIdentity {
                organization_id: org.into(), machine_id: machine.into(),
                public_key: row.get(0)?, enrolled_at: row.get(1)?,
            }),
        ).optional()?)
    }

    pub fn reset_enrollment(&self, org: &str, machine: &str, now: i64) -> Result<bool, StoreError> {
        if !valid_id(org) || !valid_id(machine) {
            return Err(StoreError::InvalidEnrollment);
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let terms = self
            .read_license(&tx, org)?
            .filter(|terms| terms.status(org, machine, now).is_enterprise())
            .ok_or(StoreError::EnterpriseInactive)?;
        let changed = tx.execute(
            "DELETE FROM enrollment WHERE organization_id = ?1 AND machine_id = ?2",
            params![org, machine],
        )? + tx.execute(
            "DELETE FROM machines WHERE organization_id = ?1 AND machine_id = ?2",
            params![org, machine],
        )?;
        if changed != 0 {
            Self::audit(
                &tx,
                now,
                org,
                Some(machine),
                "machine_enrollment_reset",
                terms.revision,
            )?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }
}
