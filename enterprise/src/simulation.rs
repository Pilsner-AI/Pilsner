use crate::{
    gate::{
        Action, ManagedRequest, PolicyExplanation, PolicyReason, Restriction, RuleSource, combine,
        combine_layers,
    },
    license::{LicenseReason, LicenseStatus},
    policy::{DEFAULT_MAX_LEASE_SECONDS, Decision, Effect, Rule, valid_resource},
    store::{EffectivePolicy, Store, StoreError},
    valid_id,
};
use rusqlite::params;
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DraftSimulationRequest {
    pub example: SimulationRequest,
    pub draft: DraftPolicy,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DraftPolicy {
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub restrictions: Vec<Restriction>,
}

#[derive(Debug, Serialize)]
pub struct DraftSimulation {
    pub hypothetical: bool,
    pub license: LicenseStatus,
    pub base_policy_revision: u64,
    #[serde(flatten)]
    pub evaluation: PolicyExplanation,
    pub rule_origin: Option<RuleOrigin>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleOrigin {
    Installed,
    Draft,
}

impl SimulationRequest {
    fn managed(&self, org: &str, machine: &str) -> Result<ManagedRequest<'_>, StoreError> {
        if !valid_id(org)
            || !valid_id(machine)
            || !valid_id(&self.subject)
            || !valid_resource(&self.resource)
            || self.groups.len() > 64
            || !self.groups.iter().all(|group| valid_id(group))
            || self.repository.as_ref().is_some_and(|repo| !valid_id(repo))
        {
            return Err(StoreError::InvalidSimulation);
        }
        Ok(ManagedRequest {
            subject: &self.subject,
            groups: &self.groups,
            repository: self.repository.as_deref(),
            action: self.action,
            resource: &self.resource,
        })
    }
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
        let managed = input.managed(org, machine)?;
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

    pub fn simulate_draft_policy(
        &self,
        org: &str,
        machine: &str,
        input: &DraftSimulationRequest,
        now: i64,
    ) -> Result<DraftSimulation, StoreError> {
        let example = input.example.managed(org, machine)?;
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let enrolled = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM machines WHERE organization_id=?1 AND machine_id=?2)",
            params![org, machine],
            |row| row.get::<_, bool>(0),
        )?;
        if !enrolled {
            return Err(StoreError::DraftTargetUnavailable);
        }
        let (license, mut base) = match self.effective_policy(&tx, org, machine, now) {
            Ok(EffectivePolicy::Active(license, lease)) => (license, lease),
            Ok(_) | Err(StoreError::Signature(_) | StoreError::WrongScope) => {
                return Err(StoreError::DraftTargetUnavailable);
            }
            Err(error) => return Err(error),
        };
        let draft = &input.draft;
        if draft.rules.len().saturating_add(draft.restrictions.len()) > 512 {
            return Err(StoreError::InvalidSimulation);
        }
        let (retained_indices, retained_denials): (Vec<_>, Vec<_>) = base
            .rules
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, rule)| rule.effect == Effect::Deny)
            .unzip();
        let mandatory = combine_layers(
            &retained_denials,
            &base.restrictions,
            machine,
            &example,
            false,
        );
        let proposed = combine(&draft.rules, &draft.restrictions, machine, &example);
        // Validate the complete draft against the signed lease limits, without
        // changing its authority or relaxing the retained rules at evaluation.
        base.rules = retained_denials;
        base.rules.extend_from_slice(&draft.rules);
        base.restrictions.extend_from_slice(&draft.restrictions);
        base.validate(DEFAULT_MAX_LEASE_SECONDS)
            .map_err(|_| StoreError::InvalidSimulation)?;
        let retained = mandatory.decision == Decision::Deny
            || (proposed.decision != Decision::Deny
                && mandatory.reason == PolicyReason::RuleApproval);
        let (mut evaluation, origin) = if retained {
            (mandatory, RuleOrigin::Installed)
        } else {
            (proposed, RuleOrigin::Draft)
        };
        if retained
            && let Some(reference) = &mut evaluation.rule
            && reference.source == RuleSource::Rules
        {
            reference.index = retained_indices[reference.index];
        }
        let rule_origin = evaluation.rule.as_ref().map(|_| origin);
        Ok(DraftSimulation {
            hypothetical: true,
            license,
            base_policy_revision: base.revision,
            evaluation,
            rule_origin,
        })
    }
}
