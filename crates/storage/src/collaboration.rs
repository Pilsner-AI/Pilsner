//! Durable collaboration memberships, invites, presence, and audit records.

use super::Store;
use anyhow::{Result, ensure};
use pilsner_domain::collaboration::{
    CollaborationActionReceipt, CollaborationAuditEvent, CollaborationComment, CollaborationRole,
    CollaborationSubjectKind, PresenceLease, WorkspaceInvite, WorkspaceMembership,
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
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

fn read_membership(
    connection: &rusqlite::Connection,
    workspace_id: &str,
    subject_id: &str,
) -> Result<Option<WorkspaceMembership>> {
    let mut statement = connection.prepare(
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

fn read_revision(connection: &rusqlite::Connection, workspace_id: &str) -> Result<i64> {
    Ok(connection.query_row(
        "SELECT COALESCE(MAX(revision), 0) FROM collaboration_audit WHERE workspace_id=?1",
        [workspace_id],
        |row| row.get(0),
    )?)
}

impl Store {
    pub fn accept_collaboration_invite(
        &mut self,
        token: &str,
        subject_id: &str,
        subject_kind: CollaborationSubjectKind,
        accepted_at: &str,
    ) -> Result<WorkspaceMembership> {
        ensure!(
            !token.is_empty() && !subject_id.is_empty(),
            "invite redemption requires a token and subject"
        );
        let digest = base16ct::lower::encode_string(&Sha256::digest(token.as_bytes()));
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let invite = tx.query_row(
            "SELECT id,workspace_id,role,expires_at FROM collaboration_invites
             WHERE token_digest=?1 AND accepted_at IS NULL AND revoked_at IS NULL",
            [digest],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    role(row.get(2)?)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )?;
        ensure!(
            invite.3.as_str() > accepted_at,
            "collaboration invite expired"
        );
        let existing: Option<(i64, bool)> = tx
            .query_row(
                "SELECT revision,revoked FROM collaboration_memberships WHERE workspace_id=?1 AND subject_id=?2",
                params![invite.1, subject_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        ensure!(
            existing.is_none_or(|(_, revoked)| revoked),
            "subject already has an active membership"
        );
        let membership = WorkspaceMembership {
            id: pilsner_domain::id("member"),
            workspace_id: invite.1.clone(),
            subject_id: subject_id.to_owned(),
            subject_kind,
            role: invite.2,
            revision: 1,
            created_at: accepted_at.to_owned(),
            updated_at: accepted_at.to_owned(),
            expires_at: None,
            revoked: false,
        };
        tx.execute(
            "INSERT INTO collaboration_memberships
             (id,workspace_id,subject_id,subject_kind,role,revision,created_at,updated_at,expires_at,revoked)
             VALUES(?1,?2,?3,?4,?5,1,?6,?6,NULL,0)",
            params![
                membership.id,
                membership.workspace_id,
                membership.subject_id,
                match subject_kind { CollaborationSubjectKind::Person => "person", CollaborationSubjectKind::Agent => "agent", CollaborationSubjectKind::Device => "device" },
                role_text(membership.role),
                accepted_at,
            ],
        )?;
        tx.execute(
            "UPDATE collaboration_invites SET accepted_at=?2 WHERE id=?1 AND accepted_at IS NULL AND revoked_at IS NULL",
            params![invite.0, accepted_at],
        )?;
        insert_audit(
            &tx,
            &membership.workspace_id,
            subject_id,
            "invite.accept",
            1,
            accepted_at,
            Some(subject_id),
        )?;
        tx.commit()?;
        Ok(membership)
    }

    pub fn collaboration_membership(
        &self,
        workspace_id: &str,
        subject_id: &str,
    ) -> Result<Option<WorkspaceMembership>> {
        read_membership(&self.0, workspace_id, subject_id)
    }

    pub fn collaboration_revision(&self, workspace_id: &str) -> Result<i64> {
        read_revision(&self.0, workspace_id)
    }

    /// Apply the local owner's reviewed decision to exactly the Device row they saw.
    pub fn change_paired_workspace_membership(
        &mut self,
        workspace_id: &str,
        subject_id: &str,
        reviewed: Option<&WorkspaceMembership>,
        active: bool,
        role: Option<CollaborationRole>,
        at: &str,
    ) -> Result<WorkspaceMembership> {
        ensure!(
            matches!(
                role,
                Some(CollaborationRole::Editor | CollaborationRole::Admin) | None
            ),
            "invalid paired workspace role"
        );
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_membership(&tx, workspace_id, subject_id)?;
        ensure!(
            current.as_ref() == reviewed
                && current
                    .as_ref()
                    .is_none_or(|row| row.subject_kind == CollaborationSubjectKind::Device),
            "collaboration membership changed; refresh and review again"
        );
        ensure!(
            !active || current.as_ref().is_some_and(|row| !row.revoked),
            "no active paired membership"
        );
        let action = match (role, active) {
            (Some(_), false) => "membership.paired_device.grant",
            (Some(_), true) => "membership.role.update",
            (None, true) => "membership.revoke",
            (None, false) => anyhow::bail!("There is no active workspace membership to revoke."),
        };
        let revision = read_revision(&tx, workspace_id)? + 1;
        let membership = WorkspaceMembership {
            id: current
                .as_ref()
                .map_or_else(|| pilsner_domain::id("member"), |row| row.id.clone()),
            workspace_id: workspace_id.to_owned(),
            subject_id: subject_id.to_owned(),
            subject_kind: CollaborationSubjectKind::Device,
            role: role
                .or_else(|| current.as_ref().map(|row| row.role))
                .ok_or_else(|| anyhow::anyhow!("missing paired role"))?,
            revision,
            created_at: current
                .as_ref()
                .map_or_else(|| at.to_owned(), |row| row.created_at.clone()),
            updated_at: at.to_owned(),
            expires_at: current.filter(|_| active).and_then(|row| row.expires_at),
            revoked: role.is_none(),
        };
        tx.execute(
            "INSERT INTO collaboration_memberships
                (id,workspace_id,subject_id,subject_kind,role,revision,created_at,updated_at,expires_at,revoked)
             VALUES(?1,?2,?3,'device',?4,?5,?6,?7,?8,?9)
             ON CONFLICT(workspace_id,subject_id) DO UPDATE SET
                role=excluded.role,revision=excluded.revision,updated_at=excluded.updated_at,
                expires_at=excluded.expires_at,revoked=excluded.revoked",
            params![
                membership.id, workspace_id, subject_id, role_text(membership.role), revision,
                membership.created_at, at, membership.expires_at, membership.revoked,
            ],
        )?;
        insert_audit(
            &tx,
            workspace_id,
            "local-owner",
            action,
            revision,
            at,
            Some(subject_id),
        )?;
        tx.commit()?;
        Ok(membership)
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

    pub fn create_collaboration_comment(
        &mut self,
        comment: &CollaborationComment,
    ) -> Result<CollaborationComment> {
        ensure!(
            !comment.body.trim().is_empty(),
            "comment body cannot be empty"
        );
        ensure!(comment.body.len() <= 16 * 1024, "comment body is too large");
        self.0.execute(
            "INSERT INTO collaboration_comments
             (id,workspace_id,author_id,body,anchor_kind,anchor_id,created_at,updated_at,deleted)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0)",
            params![
                comment.id,
                comment.workspace_id,
                comment.author_id,
                comment.body,
                comment.anchor_kind,
                comment.anchor_id,
                comment.created_at,
                comment.updated_at,
            ],
        )?;
        Ok(comment.clone())
    }

    pub fn collaboration_comments(&self, workspace_id: &str) -> Result<Vec<CollaborationComment>> {
        let mut statement = self.0.prepare(
            "SELECT id,workspace_id,author_id,body,anchor_kind,anchor_id,created_at,updated_at,deleted
             FROM collaboration_comments WHERE workspace_id=?1 AND deleted=0 ORDER BY created_at,id",
        )?;
        Ok(statement
            .query_map([workspace_id], |row| {
                Ok(CollaborationComment {
                    id: row.get(0)?,
                    workspace_id: row.get(1)?,
                    author_id: row.get(2)?,
                    body: row.get(3)?,
                    anchor_kind: row.get(4)?,
                    anchor_id: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                    deleted: row.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn collaboration_action_receipt(
        &self,
        workspace_id: &str,
        idempotency_key: &str,
    ) -> Result<Option<CollaborationActionReceipt>> {
        let mut statement = self.0.prepare(
            "SELECT id,workspace_id,actor_id,agent_id,action,idempotency_key,status,created_at
             FROM collaboration_action_receipts WHERE workspace_id=?1 AND idempotency_key=?2",
        )?;
        let mut rows = statement.query(params![workspace_id, idempotency_key])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(CollaborationActionReceipt {
            id: row.get(0)?,
            workspace_id: row.get(1)?,
            actor_id: row.get(2)?,
            agent_id: row.get(3)?,
            action: row.get(4)?,
            idempotency_key: row.get(5)?,
            status: row.get(6)?,
            created_at: row.get(7)?,
        }))
    }

    pub fn create_collaboration_action_receipt(
        &mut self,
        receipt: &CollaborationActionReceipt,
    ) -> Result<CollaborationActionReceipt> {
        self.0.execute(
            "INSERT INTO collaboration_action_receipts
             (id,workspace_id,actor_id,agent_id,action,idempotency_key,status,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                receipt.id,
                receipt.workspace_id,
                receipt.actor_id,
                receipt.agent_id,
                receipt.action,
                receipt.idempotency_key,
                receipt.status,
                receipt.created_at,
            ],
        )?;
        Ok(receipt.clone())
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
    fn paired_change_rechecks_the_reviewed_row_inside_the_write_transaction() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("host.sqlite");
        let mut store = Store::open(&path)?;
        let mut concurrent = Store::open(&path)?;
        let project = store.register("/tmp/roam-paired", "Roam", false)?;
        let workspace = store.create_workspace(
            "workspace-create",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Paired".into(),
                cwd: "/tmp/roam-paired".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let at = "2026-12-30T00:00:00Z";
        let grant = store.change_paired_workspace_membership(
            &workspace.id,
            "tablet",
            None,
            false,
            Some(CollaborationRole::Editor),
            at,
        )?;
        let replacement = WorkspaceMembership {
            id: id("member"),
            ..grant.clone()
        };
        concurrent.upsert_collaboration_membership(&replacement, "changed")?;
        let audit = concurrent.collaboration_audit(&workspace.id)?;
        for role in [Some(CollaborationRole::Admin), None] {
            assert!(
                store
                    .change_paired_workspace_membership(
                        &workspace.id,
                        "tablet",
                        Some(&grant),
                        true,
                        role,
                        at,
                    )
                    .is_err()
            );
        }
        assert_eq!(concurrent.collaboration_audit(&workspace.id)?, audit);
        assert_eq!(
            concurrent.collaboration_membership(&workspace.id, "tablet")?,
            Some(replacement)
        );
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

    #[test]
    fn comments_and_action_receipts_are_idempotent_records() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/roam-content", "Roam", false)?;
        let workspace = store.create_workspace(
            "workspace-create",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Content".into(),
                cwd: "/tmp/roam-content".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let comment = CollaborationComment {
            id: id("comment"),
            workspace_id: workspace.id.clone(),
            author_id: "mira".into(),
            body: "Review this hunk".into(),
            anchor_kind: "diff".into(),
            anchor_id: "file:1".into(),
            created_at: "2026-12-28T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
            deleted: false,
        };
        store.create_collaboration_comment(&comment)?;
        assert_eq!(store.collaboration_comments(&workspace.id)?, vec![comment]);
        let receipt = CollaborationActionReceipt {
            id: id("action"),
            workspace_id: workspace.id.clone(),
            actor_id: "mira".into(),
            agent_id: "agent-1".into(),
            action: "queue_prompt".into(),
            idempotency_key: "once".into(),
            status: "accepted".into(),
            created_at: "2026-12-28T00:00:00Z".into(),
        };
        store.create_collaboration_action_receipt(&receipt)?;
        assert_eq!(
            store.collaboration_action_receipt(&workspace.id, "once")?,
            Some(receipt)
        );
        Ok(())
    }

    #[test]
    fn invite_redemption_creates_membership_once() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/roam-invite", "Roam", false)?;
        let workspace = store.create_workspace(
            "workspace-create",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Invite".into(),
                cwd: "/tmp/roam-invite".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let invite = store.create_collaboration_invite(
            &workspace.id,
            "owner",
            CollaborationRole::Participant,
            "invite-token",
            "2026-12-28T00:00:00Z",
            "2026-12-29T00:00:00Z",
        )?;
        let member = store.accept_collaboration_invite(
            "invite-token",
            "mira",
            CollaborationSubjectKind::Person,
            "2026-12-28T01:00:00Z",
        )?;
        assert_eq!(member.role, invite.role);
        assert!(
            store
                .accept_collaboration_invite(
                    "invite-token",
                    "mira-2",
                    CollaborationSubjectKind::Person,
                    "2026-12-28T01:01:00Z"
                )
                .is_err()
        );
        Ok(())
    }
}
