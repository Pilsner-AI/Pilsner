use crate::{
    Domain, LicenseError, Trust,
    gate::{ManagedRequest, PolicyExplanation, Restriction, combine},
    valid_id,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DEFAULT_MAX_LEASE_SECONDS: i64 = 24 * 60 * 60;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyLease {
    pub schema: u16,
    pub organization_id: String,
    pub machine_id: String,
    pub license_id: String,
    pub license_revision: u64,
    pub revision: u64,
    pub issued_at: i64,
    pub expires_at: i64,
    pub rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restrictions: Vec<Restriction>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub subject: String,
    pub action: String,
    pub resource: String,
    pub effect: Effect,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Allow,
    Deny,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
    Community,
    LeaseUnavailable,
    LiveApprovalRequired,
}

impl Decision {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Community => "community",
            Self::LeaseUnavailable => "lease_unavailable",
            Self::LiveApprovalRequired => "live_approval_required",
        }
    }
}

pub(crate) fn valid_resource(subject: &str) -> bool {
    !subject.is_empty()
        && subject.len() <= 512
        && subject
            .split('/')
            .all(|segment| valid_id(segment) && !matches!(segment, "." | ".."))
}

pub(crate) fn resource_scope(rule: &str) -> bool {
    rule == "*" || rule.strip_suffix("/*").is_some_and(valid_resource) || valid_resource(rule)
}

pub(crate) fn rule_matches(rule: &Rule, subject: &str, action: &str, resource: &str) -> bool {
    (rule.subject == "*" || rule.subject == subject)
        && (rule.action == "*" || rule.action == action)
        && (rule.resource == "*"
            || rule.resource == resource
            || rule.resource.strip_suffix("/*").is_some_and(|prefix| {
                resource
                    .strip_prefix(prefix)
                    .is_some_and(|suffix| suffix.starts_with('/'))
            }))
}

impl PolicyLease {
    pub fn validate(&self, max_duration: i64) -> Result<(), LicenseError> {
        if self.schema != 1
            || !valid_id(&self.organization_id)
            || !valid_id(&self.machine_id)
            || !valid_id(&self.license_id)
            || !matches!(self.license_revision, 1..=9223372036854775807)
            || !matches!(self.revision, 1..=9223372036854775807)
        {
            return Err(LicenseError::InvalidTerms("invalid lease identity"));
        }
        if max_duration <= 0
            || max_duration > DEFAULT_MAX_LEASE_SECONDS
            || self.issued_at < 0
            || self.expires_at <= self.issued_at
            || self.expires_at - self.issued_at > max_duration
        {
            return Err(LicenseError::InvalidTerms("invalid lease time range"));
        }
        if self.rules.len() + self.restrictions.len() > 512
            || self
                .restrictions
                .iter()
                .any(|restriction| !restriction.validate())
            || self.rules.iter().any(|rule| {
                !(rule.subject == "*" || valid_id(&rule.subject))
                    || !(rule.action == "*" || valid_id(&rule.action))
                    || !resource_scope(&rule.resource)
            })
        {
            return Err(LicenseError::InvalidTerms("invalid policy scope"));
        }
        Ok(())
    }

    /// Explicit denies win; no match is deny. Resource prefix scopes match descendants only.
    pub fn decision(&self, subject: &str, action: &str, resource: &str) -> Decision {
        if !self.restrictions.is_empty()
            || !valid_id(subject)
            || !valid_id(action)
            || !valid_resource(resource)
        {
            return Decision::Deny;
        }
        let mut decision = Decision::Deny;
        for rule in &self.rules {
            if rule_matches(rule, subject, action, resource) {
                match rule.effect {
                    Effect::Deny => return Decision::Deny,
                    Effect::Allow => decision = Decision::Allow,
                }
            }
        }
        decision
    }

    pub fn managed_decision(&self, request: &ManagedRequest<'_>) -> Decision {
        self.managed_explanation(request).decision
    }

    pub fn managed_explanation(&self, request: &ManagedRequest<'_>) -> PolicyExplanation {
        combine(&self.rules, &self.restrictions, &self.machine_id, request)
    }
}

#[derive(Clone)]
pub struct PolicyVerifier {
    trust: Trust,
    max_duration: i64,
}

impl PolicyVerifier {
    pub fn new(
        keys: BTreeMap<String, [u8; 32]>,
        max_duration: Option<i64>,
    ) -> Result<Self, LicenseError> {
        let max_duration = max_duration.unwrap_or(DEFAULT_MAX_LEASE_SECONDS);
        if !(1..=DEFAULT_MAX_LEASE_SECONDS).contains(&max_duration) {
            return Err(LicenseError::InvalidTerms("invalid maximum lease duration"));
        }
        Ok(Self {
            trust: Trust::new(keys)?,
            max_duration,
        })
    }

    pub fn verify(&self, signed: &str) -> Result<PolicyLease, LicenseError> {
        let lease: PolicyLease = self.trust.verify(signed, Domain::PolicyLease)?;
        lease.validate(self.max_duration)?;
        Ok(lease)
    }
}
