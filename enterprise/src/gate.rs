use crate::{
    policy::{Decision, Effect, Rule, resource_scope, rule_matches, valid_resource},
    store::Store,
    valid_id,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    WorkspaceCreate,
    WorkspaceOpen,
    WorkspaceArchive,
    WorkspaceSetup,
    WorktreeCreate,
    WorktreeOpen,
    WorktreeArchive,
    WorktreeSetup,
    HookInstall,
    HookExecute,
    AgentCreate,
    AgentResume,
    AgentPrompt,
    AgentTurn,
    AgentCancel,
    AgentDetach,
    ToolRequest,
    ToolResult,
    PermissionGrant,
    TerminalCreate,
    TerminalInput,
    GitChange,
    ScheduleDispatch,
    HubDispatch,
    ProviderChoice,
    ModelChoice,
    MembershipChange,
    PolicyChange,
}

impl Action {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceCreate => "workspace_create",
            Self::WorkspaceOpen => "workspace_open",
            Self::WorkspaceArchive => "workspace_archive",
            Self::WorkspaceSetup => "workspace_setup",
            Self::WorktreeCreate => "worktree_create",
            Self::WorktreeOpen => "worktree_open",
            Self::WorktreeArchive => "worktree_archive",
            Self::WorktreeSetup => "worktree_setup",
            Self::HookInstall => "hook_install",
            Self::HookExecute => "hook_execute",
            Self::AgentCreate => "agent_create",
            Self::AgentResume => "agent_resume",
            Self::AgentPrompt => "agent_prompt",
            Self::AgentTurn => "agent_turn",
            Self::AgentCancel => "agent_cancel",
            Self::AgentDetach => "agent_detach",
            Self::ToolRequest => "tool_request",
            Self::ToolResult => "tool_result",
            Self::PermissionGrant => "permission_grant",
            Self::TerminalCreate => "terminal_create",
            Self::TerminalInput => "terminal_input",
            Self::GitChange => "git_change",
            Self::ScheduleDispatch => "schedule_dispatch",
            Self::HubDispatch => "hub_dispatch",
            Self::ProviderChoice => "provider_choice",
            Self::ModelChoice => "model_choice",
            Self::MembershipChange => "membership_change",
            Self::PolicyChange => "policy_change",
        }
    }

    const fn intrinsically_live(self) -> bool {
        matches!(
            self,
            Self::HookInstall | Self::PermissionGrant | Self::MembershipChange | Self::PolicyChange
        )
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum Scope {
    Organization,
    Group(String),
    Repository(String),
    Machine(String),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Restriction {
    pub scope: Scope,
    pub rule: Rule,
    #[serde(default)]
    pub live_approval: bool,
}

impl Restriction {
    pub(crate) fn validate(&self) -> bool {
        let scope_valid = match &self.scope {
            Scope::Organization => true,
            Scope::Group(id) | Scope::Repository(id) | Scope::Machine(id) => valid_id(id),
        };
        scope_valid
            && (self.rule.subject == "*" || valid_id(&self.rule.subject))
            && (self.rule.action == "*" || valid_id(&self.rule.action))
            && resource_scope(&self.rule.resource)
    }
}

pub struct ManagedRequest<'a> {
    pub subject: &'a str,
    pub groups: &'a BTreeSet<String>,
    pub repository: Option<&'a str>,
    pub action: Action,
    pub resource: &'a str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyReason {
    InvalidContext,
    ExplicitDeny,
    OrganizationGrantMissing,
    OutsideAllowList,
    IntrinsicApproval,
    RuleApproval,
    MatchingGrants,
    LicenseInactive,
    LicenseInvalid,
    LeaseMissing,
    LeaseInvalid,
    LeaseMisaligned,
    LeaseNotYetEffective,
    LeaseExpired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleSource {
    Rules,
    Restrictions,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RuleReference {
    pub source: RuleSource,
    pub index: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PolicyExplanation {
    pub decision: Decision,
    pub reason: PolicyReason,
    pub scope: Option<Scope>,
    pub rule: Option<RuleReference>,
}

fn explain(
    decision: Decision,
    reason: PolicyReason,
    scope: Option<Scope>,
    rule: Option<RuleReference>,
) -> PolicyExplanation {
    PolicyExplanation {
        decision,
        reason,
        scope,
        rule,
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    UseCommunityAuthorization,
    AllowManaged,
    DenyManaged,
    LiveApprovalRequired,
}

pub struct Gate<'a> {
    pub(crate) store: &'a Store,
    pub(crate) organization: &'a str,
    pub(crate) machine: &'a str,
}

impl<'a> Gate<'a> {
    pub fn new(store: &'a Store, organization: &'a str, machine: &'a str) -> Self {
        Self {
            store,
            organization,
            machine,
        }
    }

    /// Use only for provider-verified managed requests. Local owner recovery uses the
    /// caller's independent local authentication and does not enter this path.
    pub fn managed(&self, now: i64, request: &ManagedRequest<'_>) -> Access {
        self.managed_with_approval(now, request, None)
    }

    /// Consumes an approval only when current policy permits this exact scope with approval.
    pub fn managed_with_approval(
        &self,
        now: i64,
        request: &ManagedRequest<'_>,
        token: Option<&str>,
    ) -> Access {
        match self.store.evaluate_managed_with_approval(
            self.organization,
            self.machine,
            request,
            token,
            now,
        ) {
            Ok(Decision::Community) => Access::UseCommunityAuthorization,
            Ok(Decision::Allow) => Access::AllowManaged,
            Ok(Decision::LiveApprovalRequired) => Access::LiveApprovalRequired,
            Ok(Decision::Deny | Decision::LeaseUnavailable) | Err(_) => Access::DenyManaged,
        }
    }
}

/// Every participating layer can only restrict. Within a layer denies always
/// win, and a matching layer allow-list restricts the result to its resources.
pub(crate) fn combine(
    legacy: &[Rule],
    restrictions: &[Restriction],
    machine: &str,
    request: &ManagedRequest<'_>,
) -> PolicyExplanation {
    combine_layers(legacy, restrictions, machine, request, true)
}

/// A retained floor can narrow a draft but cannot grant it authority.
pub(crate) fn combine_layers(
    legacy: &[Rule],
    restrictions: &[Restriction],
    machine: &str,
    request: &ManagedRequest<'_>,
    require_org_grant: bool,
) -> PolicyExplanation {
    let action = request.action.as_str();
    if !valid_id(request.subject)
        || !valid_resource(request.resource)
        || request.repository.is_some_and(|repo| !valid_id(repo))
    {
        return explain(Decision::Deny, PolicyReason::InvalidContext, None, None);
    }
    let mut layers: BTreeMap<Scope, Vec<(&Rule, bool, RuleReference)>> = BTreeMap::from([(
        Scope::Organization,
        legacy
            .iter()
            .enumerate()
            .map(|(index, rule)| {
                (
                    rule,
                    false,
                    RuleReference {
                        source: RuleSource::Rules,
                        index,
                    },
                )
            })
            .collect(),
    )]);
    for (index, restriction) in restrictions.iter().enumerate() {
        let relevant = match &restriction.scope {
            Scope::Organization => true,
            Scope::Group(group) => request.groups.contains(group),
            Scope::Repository(repo) => request.repository == Some(repo),
            Scope::Machine(target) => machine == target,
        };
        if relevant {
            layers.entry(restriction.scope.clone()).or_default().push((
                &restriction.rule,
                restriction.live_approval,
                RuleReference {
                    source: RuleSource::Restrictions,
                    index,
                },
            ));
        }
    }
    let mut approval = None;
    let mut grant = None;
    for (scope, rules) in layers {
        let mut candidate = None;
        let mut accepted = None;
        for (rule, live, reference) in rules {
            if !(rule.subject == "*" || rule.subject == request.subject)
                || !(rule.action == "*" || rule.action == action)
            {
                continue;
            }
            if rule.effect == Effect::Allow {
                candidate.get_or_insert_with(|| reference.clone());
            }
            if rule_matches(rule, request.subject, action, request.resource) {
                if rule.effect == Effect::Deny {
                    return explain(
                        Decision::Deny,
                        PolicyReason::ExplicitDeny,
                        Some(scope),
                        Some(reference),
                    );
                }
                if live && approval.is_none() {
                    approval = Some((scope.clone(), reference.clone()));
                }
                accepted.get_or_insert(reference);
            }
        }
        if let Some(reference) = accepted {
            grant = Some((scope, reference));
        } else if (scope == Scope::Organization && require_org_grant) || candidate.is_some() {
            let reason = if scope == Scope::Organization && candidate.is_none() {
                PolicyReason::OrganizationGrantMissing
            } else {
                PolicyReason::OutsideAllowList
            };
            return explain(Decision::Deny, reason, Some(scope), candidate);
        }
    }
    let (scope, reference) = grant.unzip();
    if request.action.intrinsically_live() {
        return explain(
            Decision::LiveApprovalRequired,
            PolicyReason::IntrinsicApproval,
            scope,
            reference,
        );
    }
    if let Some((scope, reference)) = approval {
        return explain(
            Decision::LiveApprovalRequired,
            PolicyReason::RuleApproval,
            Some(scope),
            Some(reference),
        );
    }
    explain(
        Decision::Allow,
        PolicyReason::MatchingGrants,
        scope,
        reference,
    )
}
