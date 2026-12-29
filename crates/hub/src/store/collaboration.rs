//! Organization-backed Roam collaboration membership and revision checks.

use super::{
    Fault, Result, Store,
    database::{self, OptionalExtension, params},
    id,
};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HubCollaborationMembership {
    pub id: String,
    pub org: String,
    pub workspace: String,
    pub subject_id: String,
    pub subject_kind: String,
    pub role: String,
    pub revision: i64,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub expires_ms: Option<i64>,
    pub revoked_ms: Option<i64>,
}

fn read(row: database::Row<'_>) -> database::Result<HubCollaborationMembership> {
    Ok(HubCollaborationMembership {
        id: row.get(0)?,
        org: row.get(1)?,
        workspace: row.get(2)?,
        subject_id: row.get(3)?,
        subject_kind: row.get(4)?,
        role: row.get(5)?,
        revision: row.get(6)?,
        created_ms: row.get(7)?,
        updated_ms: row.get(8)?,
        expires_ms: row.get(9)?,
        revoked_ms: row.get(10)?,
    })
}

impl Store {
    pub fn list_collaboration_memberships(
        &self,
        org: &str,
        workspace: &str,
    ) -> Result<Vec<HubCollaborationMembership>> {
        let conn = self.lock()?;
        Ok(conn.query(
            "SELECT id,org,workspace,subject_id,subject_kind,role,revision,created_ms,updated_ms,expires_ms,revoked_ms
             FROM hub_collaboration_memberships WHERE org=?1 AND workspace=?2 ORDER BY subject_id",
            params![org, workspace],
            read,
        )?)
    }

    pub fn collaboration_membership(
        &self,
        org: &str,
        workspace: &str,
        subject_id: &str,
    ) -> Result<Option<HubCollaborationMembership>> {
        let conn = self.lock()?;
        Ok(conn.query_row(
            "SELECT id,org,workspace,subject_id,subject_kind,role,revision,created_ms,updated_ms,expires_ms,revoked_ms
             FROM hub_collaboration_memberships WHERE org=?1 AND workspace=?2 AND subject_id=?3",
            params![org, workspace, subject_id],
            read,
        ).optional()?)
    }

    pub fn set_collaboration_membership(
        &self,
        member: &HubCollaborationMembership,
        expected_revision: Option<i64>,
        actor_id: &str,
    ) -> Result<HubCollaborationMembership> {
        if !matches!(member.subject_kind.as_str(), "person" | "agent" | "device")
            || !matches!(
                member.role.as_str(),
                "viewer" | "participant" | "editor" | "admin" | "agent"
            )
            || member.revision < 1
        {
            return Err(Fault::Invalid("invalid collaboration membership".into()));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let current: Option<(i64, Option<i64>)> = tx
            .query_row(
                "SELECT revision,revoked_ms FROM hub_collaboration_memberships
             WHERE org=?1 AND workspace=?2 AND subject_id=?3",
                params![&member.org, &member.workspace, &member.subject_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some(expected) = expected_revision {
            if current.map(|value| value.0) != Some(expected) {
                return Err(Fault::Conflict(
                    "collaboration membership revision conflict".into(),
                ));
            }
        } else if current.is_some() {
            return Err(Fault::Conflict(
                "collaboration membership already exists".into(),
            ));
        }
        let revision = current.map_or(1, |value| value.0 + 1);
        tx.execute(
            "INSERT INTO hub_collaboration_memberships
             (id,org,workspace,subject_id,subject_kind,role,revision,created_ms,updated_ms,expires_ms,revoked_ms)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8,?9,NULL)
             ON CONFLICT(org,workspace,subject_id) DO UPDATE SET
             subject_kind=excluded.subject_kind,role=excluded.role,revision=excluded.revision,
             updated_ms=excluded.updated_ms,expires_ms=excluded.expires_ms,revoked_ms=NULL",
            params![&member.id, &member.org, &member.workspace, &member.subject_id, &member.subject_kind, &member.role, revision, member.updated_ms, member.expires_ms],
        )?;
        tx.execute(
            "INSERT INTO hub_collaboration_audit(id,org,workspace,actor_id,action,revision,at_ms,subject_id)
             VALUES(?1,?2,?3,?4,'membership.upsert',?5,?6,?7)",
            params![id(), &member.org, &member.workspace, actor_id, revision, member.updated_ms, &member.subject_id],
        )?;
        tx.commit()?;
        drop(conn);
        self.collaboration_membership(&member.org, &member.workspace, &member.subject_id)
            .and_then(|value| value.ok_or(Fault::Internal))
    }

    pub fn revoke_collaboration_membership(
        &self,
        org: &str,
        workspace: &str,
        subject_id: &str,
        expected_revision: i64,
        actor_id: &str,
        at_ms: i64,
    ) -> Result<HubCollaborationMembership> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let current: Option<i64> = tx.query_row(
            "SELECT revision FROM hub_collaboration_memberships WHERE org=?1 AND workspace=?2 AND subject_id=?3",
            params![org, workspace, subject_id],
            |row| row.get(0),
        ).optional()?;
        if current != Some(expected_revision) {
            return Err(Fault::Conflict(
                "collaboration membership revision conflict".into(),
            ));
        }
        let revision = expected_revision + 1;
        tx.execute(
            "UPDATE hub_collaboration_memberships SET revision=?4,updated_ms=?5,revoked_ms=?5
             WHERE org=?1 AND workspace=?2 AND subject_id=?3 AND revision=?6",
            params![
                org,
                workspace,
                subject_id,
                revision,
                at_ms,
                expected_revision
            ],
        )?;
        tx.execute(
            "INSERT INTO hub_collaboration_audit(id,org,workspace,actor_id,action,revision,at_ms,subject_id)
             VALUES(?1,?2,?3,?4,'membership.revoke',?5,?6,?7)",
            params![id(), org, workspace, actor_id, revision, at_ms, subject_id],
        )?;
        tx.commit()?;
        drop(conn);
        self.collaboration_membership(org, workspace, subject_id)
            .and_then(|value| value.ok_or(Fault::Internal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn membership_revision_and_revocation_round_trip() {
        let dir = tempdir().unwrap();
        let store = Store::open(
            &dir.path().join("hub.sqlite"),
            "roam-bootstrap-token-123456",
        )
        .unwrap();
        let member = HubCollaborationMembership {
            id: "member-1".into(),
            org: "acme".into(),
            workspace: "workspace-1".into(),
            subject_id: "mira".into(),
            subject_kind: "person".into(),
            role: "viewer".into(),
            revision: 1,
            created_ms: 100,
            updated_ms: 100,
            expires_ms: None,
            revoked_ms: None,
        };
        let first = store
            .set_collaboration_membership(&member, None, "owner")
            .unwrap();
        assert_eq!(first.revision, 1);
        assert!(
            store
                .set_collaboration_membership(&member, None, "owner")
                .is_err()
        );
        let mut changed = member.clone();
        changed.role = "editor".into();
        changed.updated_ms = 200;
        let changed = store
            .set_collaboration_membership(&changed, Some(1), "owner")
            .unwrap();
        assert_eq!(changed.revision, 2);
        let revoked = store
            .revoke_collaboration_membership("acme", "workspace-1", "mira", 2, "owner", 300)
            .unwrap();
        assert_eq!(revoked.revoked_ms, Some(300));
        assert_eq!(
            store
                .list_collaboration_memberships("acme", "workspace-1")
                .unwrap()
                .len(),
            1
        );
    }
}
