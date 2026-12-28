//! Durable collaboration memberships, invites, presence, and audit records.

use super::Store;
use anyhow::{Result, ensure};
use pilsner_domain::collaboration::{
    CollaborationAuditEvent, CollaborationRole, CollaborationSubjectKind, PresenceLease,
    WorkspaceInvite, WorkspaceMembership,
};
use rusqlite::{TransactionBehavior, params};
use sha2::{Digest, Sha256};

fn role_text(role: CollaborationRole) -> &'static str {
    match role {
        CollaborationRole::Viewer => "viewer",
        CollaborationRole::Participant => "participant",
        CollaborationRole::Editor => "editor",
        CollaborationRole::Admin => "admin",
        CollaborationRole::Agent => "agent",
    }
}

fn role(value: String) -> rusqlite::Result<CollaborationRole> {
    match value.as_str() {
        "viewer" => Ok(CollaborationRole::Viewer),
        "participant" => Ok(CollaborationRole::Participant),
        "editor" => Ok(CollaborationRole::Editor),
        "admin" => Ok(CollaborationRole::Admin),
        "agent" => Ok(CollaborationRole::Agent),
        _ => Err(rusqlite::Error::InvalidColumnType(
            0,
            "role".into(),
            rusqlite::types::Type::Text,
        )),
    }
}

fn subject_kind(value: String) -> rusqlite::Result<CollaborationSubjectKind> {
    match value.as_str() {
        "person" => Ok(CollaborationSubjectKind::Person),
        "agent" => Ok(CollaborationSubjectKind::Agent),
        "device" => Ok(CollaborationSubjectKind::Device),
        _ => Err(rusqlite::Error::InvalidColumnType(
            0,
            "subject_kind".into(),
            rusqlite::types::Type::Text,
        )),
    }
}

impl Store {
    pub fn collaboration_membership(
        &self,
        workspace_id: &str,
        subject_id: &str,
    ) -> Result<Option<WorkspaceMembership>> {
        let mut statement = self.0.prepare(
            "SELECT id,workspace_id,subject_id,subject_kind,role,revision,created_at,updated_at,
                    expires_at,revoked
             FROM collaboration_memberships
             WHERE workspace_id=?1 AND subject_id=?2",
        )?;
        let mut rows = statement.query(params![workspace_id, subject_id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(WorkspaceMembership {
            id: row.get(0)?,
            workspace_id: row.get(1)?,
            subject_id: row.get(2)?,
            subject_kind: subject_kind(row.get(3)?)?,
            role: role(row.get(4)?)?,
            revision: row.get(5)?,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
            expires_at: row.get(8)?,
            revoked: row.get(9)?,
        }))
    }

    pub fn collaboration_revision(&self, workspace_id: &str) -> Result<i64> {
        Ok(self.0.query_row(
            "SELECT COALESCE(MAX(revision), 0) FROM collaboration_audit WHERE workspace_id=?1",
            [workspace_id],
            |row| row.get(0),
        )?)
    }

    pub fn update_collaboration_membership(
        &mut self,
        workspace_id: &str,
        subject_id: &str,
        expected_revision: i64,
        role: CollaborationRole,
        actor_id: &str,
        at: &str,
    ) -> Result<WorkspaceMembership> {
        let current = self
            .collaboration_membership(workspace_id, subject_id)?
            .ok_or_else(|| anyhow::anyhow!("collaboration membership not found"))?;
        ensure!(
            !current.revoked && current.revision == expected_revision,
            "collaboration membership revision conflict"
        );
        let revision = self.collaboration_revision(workspace_id)? + 1;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE collaboration_memberships
             SET role=?3,revision=?4,updated_at=?5
             WHERE workspace_id=?1 AND subject_id=?2 AND revision=?6 AND revoked=0",
            params![
                workspace_id,
                subject_id,
                role_text(role),
                revision,
                at,
                expected_revision
            ],
        )?;
        ensure!(
            tx.changes() == 1,
            "collaboration membership changed while updating"
        );
        insert_audit(
            &tx,
            workspace_id,
            actor_id,
            "membership.role.update",
            revision,
            at,
            Some(subject_id),
        )?;
        tx.commit()?;
        self.collaboration_membership(workspace_id, subject_id)?
            .ok_or_else(|| anyhow::anyhow!("collaboration membership disappeared"))
    }

    pub fn revoke_collaboration_membership(
        &mut self,
        workspace_id: &str,
        subject_id: &str,
        expected_revision: i64,
        actor_id: &str,
        at: &str,
    ) -> Result<WorkspaceMembership> {
        let current = self
            .collaboration_membership(workspace_id, subject_id)?
            .ok_or_else(|| anyhow::anyhow!("collaboration membership not found"))?;
        ensure!(
            current.revision == expected_revision,
            "collaboration membership revision conflict"
        );
        let revision = self.collaboration_revision(workspace_id)? + 1;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE collaboration_memberships
             SET revoked=1,revision=?3,updated_at=?4
             WHERE workspace_id=?1 AND subject_id=?2 AND revision=?5",
            params![workspace_id, subject_id, revision, at, expected_revision],
        )?;
        ensure!(
            tx.changes() == 1,
            "collaboration membership changed while revoking"
        );
        insert_audit(
            &tx,
            workspace_id,
            actor_id,
            "membership.revoke",
            revision,
            at,
            Some(subject_id),
        )?;
        tx.commit()?;
        self.collaboration_membership(workspace_id, subject_id)?
            .ok_or_else(|| anyhow::anyhow!("collaboration membership disappeared"))
    }

    pub fn collaboration_memberships(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<WorkspaceMembership>> {
        let mut statement = self.0.prepare(
            "SELECT id,workspace_id,subject_id,subject_kind,role,revision,created_at,updated_at,
                    expires_at,revoked
             FROM collaboration_memberships
             WHERE workspace_id=?1 ORDER BY subject_id",
        )?;
        Ok(statement
            .query_map([workspace_id], |row| {
                Ok(WorkspaceMembership {
                    id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    subject_id: row.get(2)?,
                    subject_kind: subject_kind(row.get(3)?)?,
                    role: role(row.get(4)?)?,
                    revision: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                    expires_at: row.get(8)?,
                    revoked: row.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn upsert_collaboration_membership(
        &mut self,
        membership: &WorkspaceMembership,
        actor_id: &str,
    ) -> Result<()> {
        ensure!(
            membership.revision > 0,
            "membership revision must be positive"
        );
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO collaboration_memberships
                (id,workspace_id,subject_id,subject_kind,role,revision,created_at,updated_at,expires_at,revoked)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(workspace_id,subject_id) DO UPDATE SET
                id=excluded.id,subject_kind=excluded.subject_kind,role=excluded.role,
                revision=excluded.revision,updated_at=excluded.updated_at,
                expires_at=excluded.expires_at,revoked=excluded.revoked",
            params![
                membership.id,
                membership.workspace_id,
                membership.subject_id,
                match membership.subject_kind {
                    CollaborationSubjectKind::Person => "person",
                    CollaborationSubjectKind::Agent => "agent",
                    CollaborationSubjectKind::Device => "device",
                },
                role_text(membership.role),
                membership.revision,
                membership.created_at,
                membership.updated_at,
                membership.expires_at,
                membership.revoked,
            ],
        )?;
        insert_audit(
            &tx,
            &membership.workspace_id,
            actor_id,
            "membership.upsert",
            membership.revision,
            &membership.updated_at,
            Some(&membership.subject_id),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn create_collaboration_invite(
        &mut self,
        workspace_id: &str,
        invited_by: &str,
        role: CollaborationRole,
        token: &str,
        created_at: &str,
        expires_at: &str,
    ) -> Result<WorkspaceInvite> {
        ensure!(!token.is_empty(), "invite token cannot be empty");
        let id = pilsner_domain::id("invite");
        let digest = base16ct::lower::encode_string(&Sha256::digest(token.as_bytes()));
        self.0.execute(
            "INSERT INTO collaboration_invites
                (id,workspace_id,invited_by,role,token_digest,revision,created_at,expires_at)
             VALUES(?1,?2,?3,?4,?5,1,?6,?7)",
            params![
                id,
                workspace_id,
                invited_by,
                role_text(role),
                digest,
                created_at,
                expires_at,
            ],
        )?;
        Ok(WorkspaceInvite {
            id,
            workspace_id: workspace_id.to_owned(),
            invited_by: invited_by.to_owned(),
            role,
            token_digest: digest,
            revision: 1,
            created_at: created_at.to_owned(),
            expires_at: expires_at.to_owned(),
            accepted_at: None,
            revoked_at: None,
        })
    }

    pub fn revoke_collaboration_invite(
        &mut self,
        invite_id: &str,
        revoked_at: &str,
    ) -> Result<bool> {
        Ok(self.0.execute(
            "UPDATE collaboration_invites SET revoked_at=?2 WHERE id=?1 AND revoked_at IS NULL AND accepted_at IS NULL",
            params![invite_id, revoked_at],
        )? > 0)
    }

    pub fn collaboration_presence(
        &self,
        workspace_id: &str,
        now_ms: i64,
    ) -> Result<Vec<PresenceLease>> {
        let mut statement = self.0.prepare(
            "SELECT subject_id,workspace_id,role,last_seen_ms,expires_at_ms,focused_agent_id
             FROM collaboration_presence WHERE workspace_id=?1 AND expires_at_ms>?2
             ORDER BY subject_id",
        )?;
        Ok(statement
            .query_map(params![workspace_id, now_ms], |row| {
                Ok(PresenceLease {
                    subject_id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    role: role(row.get(2)?)?,
                    last_seen_ms: row.get(3)?,
                    expires_at_ms: row.get(4)?,
                    focused_agent_id: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn upsert_collaboration_presence(&mut self, lease: &PresenceLease) -> Result<()> {
        ensure!(
            lease.expires_at_ms > lease.last_seen_ms,
            "presence lease must expire after last seen"
        );
        self.0.execute(
            "INSERT INTO collaboration_presence
                (workspace_id,subject_id,role,last_seen_ms,expires_at_ms,focused_agent_id)
             VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(workspace_id,subject_id) DO UPDATE SET
                role=excluded.role,last_seen_ms=excluded.last_seen_ms,
                expires_at_ms=excluded.expires_at_ms,focused_agent_id=excluded.focused_agent_id",
            params![
                lease.workspace_id,
                lease.subject_id,
                role_text(lease.role),
                lease.last_seen_ms,
                lease.expires_at_ms,
                lease.focused_agent_id,
            ],
        )?;
        Ok(())
    }

    pub fn collaboration_audit(&self, workspace_id: &str) -> Result<Vec<CollaborationAuditEvent>> {
        let mut statement = self.0.prepare(
            "SELECT id,workspace_id,actor_id,action,revision,at,subject_id
             FROM collaboration_audit WHERE workspace_id=?1 ORDER BY revision,id",
        )?;
        Ok(statement
            .query_map([workspace_id], |row| {
                Ok(CollaborationAuditEvent {
                    id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    actor_id: row.get(2)?,
                    action: row.get(3)?,
                    revision: row.get(4)?,
                    at: row.get(5)?,
                    subject_id: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
}

fn insert_audit(
    tx: &rusqlite::Transaction<'_>,
    workspace_id: &str,
    actor_id: &str,
    action: &str,
    revision: i64,
    at: &str,
    subject_id: Option<&str>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO collaboration_audit(id,workspace_id,actor_id,action,revision,at,subject_id)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            pilsner_domain::id("audit"),
            workspace_id,
            actor_id,
            action,
            revision,
            at,
            subject_id
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::{Workspace, id};
    use tempfile::tempdir;

    #[test]
    fn membership_presence_and_audit_round_trip() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/roam-project", "Roam", false)?;
        let workspace = store.create_workspace(
            "workspace-create",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Shared workspace".into(),
                cwd: "/tmp/roam-project".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let membership = WorkspaceMembership {
            id: id("member"),
            workspace_id: workspace.id.clone(),
            subject_id: "person-mira".into(),
            subject_kind: CollaborationSubjectKind::Person,
            role: CollaborationRole::Editor,
            revision: 1,
            created_at: "2026-12-28T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
            expires_at: None,
            revoked: false,
        };
        store.upsert_collaboration_membership(&membership, "owner")?;
        assert_eq!(
            store.collaboration_memberships(&workspace.id)?,
            vec![membership]
        );

        store.upsert_collaboration_presence(&PresenceLease {
            subject_id: "person-mira".into(),
            workspace_id: workspace.id.clone(),
            role: CollaborationRole::Editor,
            last_seen_ms: 100,
            expires_at_ms: 200,
            focused_agent_id: None,
        })?;
        assert_eq!(store.collaboration_presence(&workspace.id, 150)?.len(), 1);
        assert!(store.collaboration_presence(&workspace.id, 200)?.is_empty());

        let audit = store.collaboration_audit(&workspace.id)?;
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "membership.upsert");
        Ok(())
    }

    #[test]
    fn membership_updates_are_revision_checked_and_audited() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/roam-revision", "Roam", false)?;
        let workspace = store.create_workspace(
            "workspace-create",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Revision workspace".into(),
                cwd: "/tmp/roam-revision".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let membership = WorkspaceMembership {
            id: id("member"),
            workspace_id: workspace.id.clone(),
            subject_id: "person-mira".into(),
            subject_kind: CollaborationSubjectKind::Person,
            role: CollaborationRole::Viewer,
            revision: 1,
            created_at: "2026-12-28T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
            expires_at: None,
            revoked: false,
        };
        store.upsert_collaboration_membership(&membership, "owner")?;
        let updated = store.update_collaboration_membership(
            &workspace.id,
            "person-mira",
            1,
            CollaborationRole::Editor,
            "owner",
            "2026-12-28T00:01:00Z",
        )?;
        assert_eq!(updated.role, CollaborationRole::Editor);
        assert_eq!(updated.revision, 2);
        assert!(
            store
                .update_collaboration_membership(
                    &workspace.id,
                    "person-mira",
                    1,
                    CollaborationRole::Admin,
                    "owner",
                    "2026-12-28T00:02:00Z",
                )
                .is_err()
        );
        let revoked = store.revoke_collaboration_membership(
            &workspace.id,
            "person-mira",
            2,
            "owner",
            "2026-12-28T00:03:00Z",
        )?;
        assert!(revoked.revoked);
        assert_eq!(store.collaboration_revision(&workspace.id)?, 3);
        assert_eq!(store.collaboration_audit(&workspace.id)?.len(), 3);
        Ok(())
    }
}
