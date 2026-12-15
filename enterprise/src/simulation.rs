use crate::{
    gate::{Action, ManagedRequest, PolicyExplanation, PolicyReason},
    license::{LicenseReason, LicenseStatus},
    policy::{Decision, valid_resource},
    store::{EffectivePolicy, Store, StoreError},
    valid_id,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationRequest {
    pub subject: String,
    #[serde(default)]
    pub groups: BTreeSet<String>,
    pub repository: Option<String>,
    pub action: Action,
    pub resource: String,
}

#[derive(Debug, Serialize)]
pub struct Simulation {
    pub license: LicenseStatus,
    pub policy_revision: Option<u64>,
    #[serde(flatten)]
    pub evaluation: PolicyExplanation,
}

impl Store {
    /// Uses the current signed snapshot without creating audit, approval, or work records.
    pub fn simulate_policy(
        &self,
        org: &str,
        machine: &str,
        input: &SimulationRequest,
        now: i64,
    ) -> Result<Simulation, StoreError> {
        if !valid_id(org)
            || !valid_id(machine)
            || !valid_id(&input.subject)
            || !valid_resource(&input.resource)
            || input.groups.len() > 64
            || !input.groups.iter().all(|group| valid_id(group))
            || input
                .repository
                .as_ref()
                .is_some_and(|repo| !valid_id(repo))
        {
            return Err(StoreError::InvalidSimulation);
        }
        let managed = ManagedRequest {
            subject: &input.subject,
            groups: &input.groups,
            repository: input.repository.as_deref(),
            action: input.action,
            resource: &input.resource,
        };
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let without_rule = |license, policy_revision, decision, reason| Simulation {
            license,
            policy_revision,
            evaluation: PolicyExplanation {
                decision,
                reason,
                scope: None,
                rule: None,
            },
        };
        Ok(match self.effective_policy(&tx, org, machine, now) {
            Ok(EffectivePolicy::Inactive(license)) => without_rule(
                license,
                None,
                Decision::Community,
                PolicyReason::LicenseInactive,
            ),
            Ok(EffectivePolicy::Unavailable {
                license,
                policy_revision,
                reason,
            }) => without_rule(license, policy_revision, Decision::LeaseUnavailable, reason),
            Ok(EffectivePolicy::Active(license, policy)) => Simulation {
                license,
                policy_revision: Some(policy.revision),
                evaluation: policy.managed_explanation(&managed),
            },
            Err(StoreError::Signature(_) | StoreError::WrongScope) => without_rule(
                LicenseStatus::community(LicenseReason::Invalid),
                None,
                Decision::Deny,
                PolicyReason::LicenseInvalid,
            ),
            Err(error) => return Err(error),
        })
    }
}
