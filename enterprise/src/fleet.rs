//! Signed policy distribution for enrolled machines and their existing local stores.
use crate::{
    http::{hex32, utc_seconds},
    license::LicenseStatus,
    policy::Decision,
    store::{Store, StoreError, lease_matches_license},
    valid_id,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{net::IpAddr, time::Duration};
use url::Url;

mod groups;
mod history;
mod inventory;
mod refresh;
mod rollout;
pub use groups::{GroupPolicyRollout, MachineGroup, MachineGroupUpdate};
pub use history::{PolicyHistory, PolicyRevision, PolicyRollback, PolicyRollbackResult};
pub(crate) use history::{backfill_policy_history, record_policy_history};
pub use inventory::{FleetInventory, FleetMachine, FleetMachineState};
pub use refresh::{RefreshEvent, RefreshLock, RefreshSchedule};
pub use rollout::{
    MAX_ROLLOUT_BYTES, PolicyRollout, PolicyRolloutResult, RolloutMachine, RolloutTarget,
};

const PROOF_SKEW: i64 = 60;
const MAX_BUNDLE: usize = 2 * crate::MAX_SIGNED_DOCUMENT_BYTES + 4_096;
const UNAVAILABLE: &str = "management policy service unavailable";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineProof {
    pub issued_at: i64,
    pub nonce: String,
    pub signature: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyBundle {
    pub signed_license: String,
    pub signed_policy: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Reconciliation {
    pub license: LicenseStatus,
    pub policy_revision: Option<u64>,
    pub policy_expires_at: Option<i64>,
}

pub fn policy_proof_message(
    org: &str,
    machine: &str,
    issued_at: i64,
    nonce: &str,
) -> Result<Vec<u8>, StoreError> {
    if !valid_id(org)
        || !valid_id(machine)
        || issued_at < 0
        || nonce.len() != 43
        || !URL_SAFE_NO_PAD
            .decode(nonce)
            .is_ok_and(|value| value.len() == 32)
    {
        return Err(StoreError::InvalidMachineProof);
    }
    let mut message = b"pilsner-enterprise/machine-policy-fetch/v1\0".to_vec();
    for part in [org, machine, nonce] {
        message.extend_from_slice(part.as_bytes());
        message.push(0);
    }
    message.extend_from_slice(&issued_at.to_be_bytes());
    Ok(message)
}

impl MachineProof {
    pub fn sign(org: &str, machine: &str, key: &SigningKey, now: i64) -> Result<Self, StoreError> {
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|_| StoreError::StoreUnavailable)?;
        let nonce = URL_SAFE_NO_PAD.encode(random);
        let message = policy_proof_message(org, machine, now, &nonce)?;
        Ok(Self {
            issued_at: now,
            nonce,
            signature: URL_SAFE_NO_PAD.encode(key.sign(&message).to_bytes()),
        })
    }
}

impl Store {
    pub fn fetch_machine_policy(
        &self,
        org: &str,
        machine: &str,
        proof: &MachineProof,
        now: i64,
    ) -> Result<PolicyBundle, StoreError> {
        let invalid = || StoreError::InvalidMachineProof;
        if proof.issued_at.abs_diff(now) > PROOF_SKEW as u64 || proof.signature.len() != 86 {
            return Err(invalid());
        }
        let message = policy_proof_message(org, machine, proof.issued_at, &proof.nonce)?;
        let signature = URL_SAFE_NO_PAD
            .decode(&proof.signature)
            .map_err(|_| invalid())?;
        let signature = Signature::from_slice(&signature).map_err(|_| invalid())?;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let public: String = tx
            .query_row(
                "SELECT public_key FROM machines WHERE organization_id=?1 AND machine_id=?2",
                params![org, machine],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(invalid)?;
        let public = hex32(&public).map_err(|_| invalid())?;
        let key = VerifyingKey::from_bytes(&public).map_err(|_| invalid())?;
        key.verify_strict(&message, &signature)
            .map_err(|_| invalid())?;
        let license = self.read_license(&tx, org)?.ok_or_else(invalid)?;
        if !license.status(org, machine, now).is_enterprise() {
            return Err(invalid());
        }
        tx.execute("DELETE FROM policy_proofs WHERE expires_at <= ?1", [now])?;
        let expires = proof.issued_at.saturating_add(PROOF_SKEW + 1);
        if tx.execute(
            "INSERT INTO policy_proofs (org,machine,nonce,expires_at) VALUES (?1,?2,?3,?4)
             ON CONFLICT DO NOTHING",
            params![org, machine, proof.nonce, expires],
        )? != 1
        {
            return Err(invalid());
        }
        let signed_license = tx.query_row(
            "SELECT signed FROM licenses WHERE organization_id=?1",
            [org],
            |row| row.get(0),
        )?;
        let (signed_policy, policy_revision) = match self.read_policy(&tx, org, machine) {
            Ok(Some(policy)) if lease_matches_license(&policy, &license, now) => (
                Some(tx.query_row(
                    "SELECT signed FROM policies WHERE organization_id=?1 AND machine_id=?2",
                    params![org, machine],
                    |row| row.get(0),
                )?),
                Some(policy.revision),
            ),
            Ok(_) | Err(StoreError::Signature(_) | StoreError::WrongScope) => (None, None),
            Err(error) => return Err(error),
        };
        tx.execute(
            "INSERT INTO machine_policy_fetches
                 (organization_id,machine_id,fetched_at,license_revision,policy_revision)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT (organization_id,machine_id) DO UPDATE SET
                 fetched_at=excluded.fetched_at,license_revision=excluded.license_revision,
                 policy_revision=excluded.policy_revision",
            params![
                org,
                machine,
                now,
                license.revision as i64,
                policy_revision.map(|revision| revision as i64)
            ],
        )?;
        tx.commit()?;
        Ok(PolicyBundle {
            signed_license,
            signed_policy,
        })
    }

    /// Validate and install both revisions together. A transport error never changes this store.
    pub fn reconcile_machine_policy(
        &self,
        org: &str,
        machine: &str,
        bundle: &PolicyBundle,
        now: i64,
    ) -> Result<Reconciliation, StoreError> {
        let license = self.license.verify(&bundle.signed_license)?;
        if license.organization_id != org || !valid_id(machine) {
            return Err(StoreError::WrongScope);
        }
        let status = license.status(org, machine, now);
        let policy = bundle
            .signed_policy
            .as_ref()
            .map(|signed| {
                let lease = self.policy.verify(signed)?;
                if lease.organization_id != org || lease.machine_id != machine {
                    return Err(StoreError::WrongScope);
                }
                Ok((signed, lease))
            })
            .transpose()?;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.install_license_in(&tx, org, &bundle.signed_license, &license, now)?;
        if let Some((signed, policy)) = policy {
            self.install_policy_in(&tx, signed, &policy, &license, now)?;
        }
        let mut policy_expires_at = None;
        let (_, revision) = self.with_policy(&tx, org, machine, now, |lease| {
            policy_expires_at = Some(lease.expires_at);
            Decision::Deny
        })?;
        tx.commit()?;
        Ok(Reconciliation {
            license: status,
            policy_revision: (revision != 0).then_some(revision),
            policy_expires_at,
        })
    }
}

/// Fetch once over HTTPS (plain HTTP only for numeric loopback fixtures).
pub async fn fetch(
    endpoint: &str,
    org: &str,
    machine: &str,
    key: &SigningKey,
    now: i64,
) -> anyhow::Result<PolicyBundle> {
    MachineClient::new(endpoint, org, machine, key.clone())?
        .fetch(now)
        .await
}

pub struct MachineClient {
    org: String,
    machine: String,
    key: SigningKey,
    url: Url,
    client: reqwest::Client,
}

impl MachineClient {
    pub fn new(endpoint: &str, org: &str, machine: &str, key: SigningKey) -> anyhow::Result<Self> {
        anyhow::ensure!(
            valid_id(org) && valid_id(machine),
            "invalid organization or machine"
        );
        let mut url =
            Url::parse(endpoint).map_err(|_| anyhow::anyhow!("invalid management origin"))?;
        let local = matches!(url.host(), Some(url::Host::Ipv4(ip)) if IpAddr::V4(ip).is_loopback())
            || matches!(url.host(), Some(url::Host::Ipv6(ip)) if IpAddr::V6(ip).is_loopback());
        anyhow::ensure!(
            (url.scheme() == "https" || (url.scheme() == "http" && local))
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path() == "/",
            "management origin must be HTTPS, or numeric loopback HTTP, with no path or credentials"
        );
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid management origin"))?
            .extend([
                "v1",
                "organizations",
                org,
                "machines",
                machine,
                "policy",
                "fetch",
            ]);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        Ok(Self {
            org: org.into(),
            machine: machine.into(),
            key,
            url,
            client,
        })
    }

    async fn fetch(&self, now: i64) -> anyhow::Result<PolicyBundle> {
        let proof = MachineProof::sign(&self.org, &self.machine, &self.key, now)?;
        let mut response = self
            .client
            .post(self.url.clone())
            .json(&proof)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        anyhow::ensure!(
            response.status().is_success(),
            "management policy fetch rejected (HTTP {})",
            response.status()
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?
        {
            anyhow::ensure!(
                bytes.len() + chunk.len() <= MAX_BUNDLE,
                "management policy bundle too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid management policy bundle"))
    }
}

pub async fn reconcile(
    store: &Store,
    endpoint: &str,
    org: &str,
    machine: &str,
    key: &SigningKey,
) -> anyhow::Result<Reconciliation> {
    let bundle = fetch(endpoint, org, machine, key, utc_seconds()).await?;
    Ok(store.reconcile_machine_policy(org, machine, &bundle, utc_seconds())?)
}
