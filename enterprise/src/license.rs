pub use crate::LicenseError;
use crate::{Domain, Trust, valid_id};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LicenseTerms {
    pub schema: u16,
    pub license_id: String,
    pub organization_id: String,
    pub revision: u64,
    pub not_before: i64,
    pub expires_at: i64,
    pub max_machines: u32,
    pub machine_ids: BTreeSet<String>,
    pub revoked: bool,
}

impl LicenseTerms {
    pub fn validate(&self) -> Result<(), LicenseError> {
        if self.schema != 1
            || !valid_id(&self.license_id)
            || !valid_id(&self.organization_id)
            || self.revision == 0
            || self.revision > i64::MAX as u64
        {
            return Err(LicenseError::InvalidTerms("invalid license identity"));
        }
        if self.not_before < 0 || self.expires_at <= self.not_before {
            return Err(LicenseError::InvalidTerms("invalid license time range"));
        }
        if self.max_machines == 0
            || self.machine_ids.len() > self.max_machines as usize
            || self.machine_ids.iter().any(|id| !valid_id(id))
        {
            return Err(LicenseError::InvalidTerms("invalid licensed machine slots"));
        }
        if self.revoked && !self.machine_ids.is_empty() {
            return Err(LicenseError::InvalidTerms(
                "revoked licenses cannot have machines",
            ));
        }
        Ok(())
    }

    pub(crate) fn status(&self, org_id: &str, machine_id: &str, now: i64) -> LicenseStatus {
        let reason = if self.organization_id != org_id {
            return LicenseStatus::community(LicenseReason::WrongOrganization);
        } else if self.revoked {
            LicenseReason::Revoked
        } else if now >= self.expires_at {
            LicenseReason::Expired
        } else if now < self.not_before {
            LicenseReason::NotYetValid
        } else if !self.machine_ids.contains(machine_id) {
            LicenseReason::MachineNotLicensed
        } else {
            LicenseReason::Active
        };
        LicenseStatus {
            edition: if reason == LicenseReason::Active {
                Edition::Enterprise
            } else {
                Edition::Community
            },
            reason,
            expires_at: Some(self.expires_at),
            revision: Some(self.revision),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Edition {
    Community,
    Enterprise,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseReason {
    Missing,
    Invalid,
    WrongOrganization,
    MachineNotLicensed,
    NotYetValid,
    Expired,
    Active,
    Revoked,
    Superseded,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LicenseStatus {
    pub edition: Edition,
    pub reason: LicenseReason,
    pub expires_at: Option<i64>,
    pub revision: Option<u64>,
}

impl LicenseStatus {
    pub const fn community(reason: LicenseReason) -> Self {
        Self {
            edition: Edition::Community,
            reason,
            expires_at: None,
            revision: None,
        }
    }

    pub const fn is_enterprise(self) -> bool {
        matches!(self.edition, Edition::Enterprise)
    }
}

#[derive(Clone)]
pub struct LicenseVerifier(Trust);

impl LicenseVerifier {
    pub fn new(keys: BTreeMap<String, [u8; 32]>) -> Result<Self, LicenseError> {
        Trust::new(keys).map(Self)
    }

    pub fn verify(&self, signed: &str) -> Result<LicenseTerms, LicenseError> {
        let terms: LicenseTerms = self.0.verify(signed, Domain::License)?;
        terms.validate()?;
        Ok(terms)
    }

    pub fn status(
        &self,
        signed: Option<&str>,
        org_id: &str,
        machine_id: &str,
        now: i64,
    ) -> LicenseStatus {
        match signed.map(|signed| self.verify(signed)) {
            None => LicenseStatus::community(LicenseReason::Missing),
            Some(Ok(terms)) => terms.status(org_id, machine_id, now),
            Some(Err(_)) => LicenseStatus::community(LicenseReason::Invalid),
        }
    }
}
