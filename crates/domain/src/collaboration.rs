//! Shared workspace collaboration identities and authorization primitives.
//!
//! These types are transport and storage agnostic. The host remains the
//! authority for local workspaces; Hub and hosted relay layers carry the same
//! records without changing their meaning.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Ord, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub enum CollaborationRole {
    Viewer,
    Participant,
    Editor,
    Admin,
    Agent,
}

impl CollaborationRole {
    pub const fn can_view(self) -> bool {
        true
    }

    pub const fn can_comment(self) -> bool {
        matches!(self, Self::Participant | Self::Editor | Self::Admin)
    }

    pub const fn can_edit(self) -> bool {
        matches!(self, Self::Editor | Self::Admin)
    }

    pub const fn can_manage_members(self) -> bool {
        matches!(self, Self::Admin)
    }

    pub const fn can_run_agent(self) -> bool {
        matches!(self, Self::Editor | Self::Admin | Self::Agent)
    }

    pub const fn is_service_principal(self) -> bool {
        matches!(self, Self::Agent)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CollaborationSubjectKind {
    Person,
    Agent,
    Device,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMembership {
    pub id: String,
    pub workspace_id: String,
    pub subject_id: String,
    pub subject_kind: CollaborationSubjectKind,
    pub role: CollaborationRole,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInvite {
    pub id: String,
    pub workspace_id: String,
    pub invited_by: String,
    pub role: CollaborationRole,
    pub token_digest: String,
    pub revision: i64,
    pub created_at: String,
    pub expires_at: String,
    #[serde(default)]
    pub accepted_at: Option<String>,
    #[serde(default)]
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceLease {
    pub subject_id: String,
    pub workspace_id: String,
    pub role: CollaborationRole,
    pub last_seen_ms: i64,
    pub expires_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_agent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollaborationGrant {
    pub membership_id: String,
    pub workspace_id: String,
    pub role: CollaborationRole,
    pub revision: i64,
    pub issued_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollaborationAuditEvent {
    pub id: String,
    pub workspace_id: String,
    pub actor_id: String,
    pub action: String,
    pub revision: i64,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollaborationComment {
    pub id: String,
    pub workspace_id: String,
    pub author_id: String,
    pub body: String,
    pub anchor_kind: String,
    pub anchor_id: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollaborationActionReceipt {
    pub id: String,
    pub workspace_id: String,
    pub actor_id: String,
    pub agent_id: String,
    pub action: String,
    pub idempotency_key: String,
    pub status: String,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_capabilities_are_monotonic_for_human_roles() {
        assert!(CollaborationRole::Viewer.can_view());
        assert!(!CollaborationRole::Viewer.can_comment());
        assert!(CollaborationRole::Participant.can_comment());
        assert!(CollaborationRole::Editor.can_edit());
        assert!(CollaborationRole::Admin.can_manage_members());
        assert!(CollaborationRole::Agent.can_run_agent());
        assert!(!CollaborationRole::Agent.can_manage_members());
    }

    #[test]
    fn role_wire_names_are_stable() {
        assert_eq!(
            serde_json::to_string(&CollaborationRole::Viewer).unwrap(),
            "\"viewer\""
        );
        assert_eq!(
            serde_json::to_string(&CollaborationRole::Participant).unwrap(),
            "\"participant\""
        );
        assert_eq!(
            serde_json::to_string(&CollaborationRole::Editor).unwrap(),
            "\"editor\""
        );
        assert_eq!(
            serde_json::to_string(&CollaborationRole::Admin).unwrap(),
            "\"admin\""
        );
        assert_eq!(
            serde_json::to_string(&CollaborationRole::Agent).unwrap(),
            "\"agent\""
        );
    }
}
