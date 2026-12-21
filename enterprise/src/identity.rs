use crate::{
    store::{Store, StoreError},
    valid_id,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[cfg(feature = "sso")]
pub const SESSION_SECONDS: i64 = 8 * 60 * 60;
#[cfg(feature = "sso")]
pub const CHALLENGE_SECONDS: i64 = 5 * 60;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Principal {
    pub id: String,
    pub user_name: String,
    pub display_name: Option<String>,
    pub external_id: Option<String>,
    pub active: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Group {
    pub id: String,
    pub display_name: String,
    pub external_id: Option<String>,
    pub members: BTreeSet<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionIdentity {
    pub organization_id: String,
    pub user: Principal,
    pub groups: BTreeSet<String>,
    pub expires_at: i64,
}

#[cfg(feature = "sso")]
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SsoPending {
    pub state: String,
    pub nonce: String,
    pub code_verifier: String,
}

pub(crate) fn token() -> Result<String, StoreError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| StoreError::StoreUnavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

pub(crate) fn identity_text(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn sql_conflict(error: rusqlite::Error) -> StoreError {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
        StoreError::IdentityConflict
    } else {
        error.into()
    }
}

fn user_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Principal> {
    Ok(Principal {
        id: row.get(0)?,
        user_name: row.get(1)?,
        display_name: row.get(2)?,
        external_id: row.get(3)?,
        active: row.get(4)?,
    })
}

fn find_user(conn: &Connection, org: &str, id: &str) -> Result<Option<Principal>, StoreError> {
    Ok(conn.query_row(
        "SELECT id, user_name, display_name, external_id, active FROM directory_users WHERE org=?1 AND id=?2",
        params![org, id], user_row
    ).optional()?)
}

fn find_group(conn: &Connection, org: &str, id: &str) -> Result<Option<Group>, StoreError> {
    let group = conn
        .query_row(
            "SELECT id, name, external_id FROM directory_groups WHERE org=?1 AND id=?2",
            params![org, id],
            |row| {
                Ok(Group {
                    id: row.get(0)?,
                    display_name: row.get(1)?,
                    external_id: row.get(2)?,
                    members: BTreeSet::new(),
                })
            },
        )
        .optional()?;
    let Some(mut group) = group else {
        return Ok(None);
    };
    let mut stmt = conn.prepare(
        "SELECT user_id FROM directory_members WHERE org=?1 AND group_id=?2 ORDER BY user_id",
    )?;
    group.members = stmt
        .query_map(params![org, id], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(Some(group))
}

impl Store {
    pub(crate) fn require_org(
        &self,
        db: &Connection,
        org: &str,
        now: i64,
    ) -> Result<u64, StoreError> {
        let terms = self
            .read_license(db, org)?
            .ok_or(StoreError::EnterpriseInactive)?;
        if terms.revoked || !(terms.not_before..terms.expires_at).contains(&now) {
            return Err(StoreError::EnterpriseInactive);
        }
        Ok(terms.revision)
    }

    pub fn users(&self, org: &str, now: i64) -> Result<Vec<Principal>, StoreError> {
        let db = self.conn()?;
        self.require_org(&db, org, now)?;
        let mut stmt = db.prepare("SELECT id, user_name, display_name, external_id, active FROM directory_users WHERE org=?1 ORDER BY id")?;
        Ok(stmt.query_map([org], user_row)?.collect::<Result<_, _>>()?)
    }

    pub fn user(&self, org: &str, id: &str, now: i64) -> Result<Principal, StoreError> {
        let db = self.conn()?;
        self.require_org(&db, org, now)?;
        find_user(&db, org, id)?.ok_or(StoreError::IdentityNotFound)
    }

    /// SCIM deprovisioning is reversible provisioning state, but all prior sessions are erased.
    pub fn put_user(
        &self,
        org: &str,
        id: Option<&str>,
        mut user: Principal,
        now: i64,
    ) -> Result<Principal, StoreError> {
        if !identity_text(&user.user_name)
            || user
                .display_name
                .as_deref()
                .is_some_and(|value| !identity_text(value))
            || user
                .external_id
                .as_deref()
                .is_some_and(|value| !identity_text(value))
        {
            return Err(StoreError::InvalidIdentity);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = self.require_org(&tx, org, now)?;
        let event = if let Some(id) = id {
            let prior = find_user(&tx, org, id)?.ok_or(StoreError::IdentityNotFound)?;
            user.id = id.into();
            tx.execute(
                "UPDATE directory_users SET user_name=?3, display_name=?4, external_id=?5, active=?6 WHERE org=?1 AND id=?2",
                params![org, id, user.user_name, user.display_name, user.external_id, user.active],
            ).map_err(sql_conflict)?;
            if prior.active && !user.active {
                tx.execute(
                    "DELETE FROM identity_sessions WHERE org=?1 AND user_id=?2",
                    params![org, id],
                )?;
                "user_deprovisioned"
            } else {
                "user_updated"
            }
        } else {
            user.id = token()?;
            tx.execute(
                "INSERT INTO directory_users (org,id,user_name,display_name,external_id,active) VALUES (?1,?2,?3,?4,?5,?6)",
                params![org, user.id, user.user_name, user.display_name, user.external_id, user.active]
            ).map_err(sql_conflict)?;
            "user_provisioned"
        };
        Self::audit_identity(&tx, now, org, event, Some(&user.id), revision)?;
        tx.commit()?;
        Ok(user)
    }

    pub fn delete_user(&self, org: &str, id: &str, now: i64) -> Result<(), StoreError> {
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = self.require_org(&tx, org, now)?;
        if tx.execute(
            "DELETE FROM directory_users WHERE org=?1 AND id=?2",
            params![org, id],
        )? != 1
        {
            return Err(StoreError::IdentityNotFound);
        }
        Self::audit_identity(&tx, now, org, "user_deleted", Some(id), revision)?;
        tx.commit()?;
        Ok(())
    }

    pub fn groups(&self, org: &str, now: i64) -> Result<Vec<Group>, StoreError> {
        let mut db = self.conn()?;
        let tx = db.transaction()?;
        self.require_org(&tx, org, now)?;
        let mut stmt = tx.prepare("SELECT id FROM directory_groups WHERE org=?1 ORDER BY id")?;
        let ids: Vec<String> = stmt
            .query_map([org], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        ids.into_iter()
            .map(|id| find_group(&tx, org, &id)?.ok_or(StoreError::IdentityNotFound))
            .collect()
    }

    pub fn group(&self, org: &str, id: &str, now: i64) -> Result<Group, StoreError> {
        let mut db = self.conn()?;
        let tx = db.transaction()?;
        self.require_org(&tx, org, now)?;
        find_group(&tx, org, id)?.ok_or(StoreError::IdentityNotFound)
    }

    pub fn put_group(
        &self,
        org: &str,
        id: Option<&str>,
        mut group: Group,
        now: i64,
    ) -> Result<Group, StoreError> {
        if !identity_text(&group.display_name)
            || group.members.len() > 5000
            || group
                .external_id
                .as_deref()
                .is_some_and(|value| !identity_text(value))
        {
            return Err(StoreError::InvalidIdentity);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = self.require_org(&tx, org, now)?;
        if let Some(id) = id {
            group.id = id.into();
            if tx
                .execute(
                    "UPDATE directory_groups SET name=?3, external_id=?4 WHERE org=?1 AND id=?2",
                    params![org, id, group.display_name, group.external_id],
                )
                .map_err(sql_conflict)?
                != 1
            {
                return Err(StoreError::IdentityNotFound);
            }
        } else {
            group.id = token()?;
            tx.execute(
                "INSERT INTO directory_groups (org,id,name,external_id) VALUES (?1,?2,?3,?4)",
                params![org, group.id, group.display_name, group.external_id],
            )
            .map_err(sql_conflict)?;
        }
        tx.execute(
            "DELETE FROM directory_members WHERE org=?1 AND group_id=?2",
            params![org, group.id],
        )?;
        for member in &group.members {
            tx.execute(
                "INSERT INTO directory_members (org,group_id,user_id) VALUES (?1,?2,?3)",
                params![org, group.id, member],
            )
            .map_err(sql_conflict)?;
        }
        Self::audit_identity(&tx, now, org, "group_updated", Some(&group.id), revision)?;
        tx.commit()?;
        Ok(group)
    }

    pub fn delete_group(&self, org: &str, id: &str, now: i64) -> Result<(), StoreError> {
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = self.require_org(&tx, org, now)?;
        if tx.execute(
            "DELETE FROM directory_groups WHERE org=?1 AND id=?2",
            params![org, id],
        )? != 1
        {
            return Err(StoreError::IdentityNotFound);
        }
        Self::audit_identity(&tx, now, org, "group_deleted", Some(id), revision)?;
        tx.commit()?;
        Ok(())
    }

    pub fn link_identity(
        &self,
        org: &str,
        provider: &str,
        subject: &str,
        user: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        if !valid_id(provider) || !identity_text(subject) {
            return Err(StoreError::InvalidIdentity);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = self.require_org(&tx, org, now)?;
        if find_user(&tx, org, user)?.is_none() {
            return Err(StoreError::IdentityNotFound);
        }
        tx.execute(
            "INSERT INTO identity_links (org, provider, subject, user_id) VALUES (?1,?2,?3,?4)",
            params![org, provider, subject, user],
        )
        .map_err(sql_conflict)?;
        Self::audit_identity(&tx, now, org, "identity_linked", Some(user), revision)?;
        tx.commit()?;
        Ok(())
    }

    pub fn revoke_sessions(&self, org: &str, user: &str, now: i64) -> Result<u64, StoreError> {
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = self.require_org(&tx, org, now)?;
        if find_user(&tx, org, user)?.is_none() {
            return Err(StoreError::IdentityNotFound);
        }
        let count = tx.execute(
            "DELETE FROM identity_sessions WHERE org=?1 AND user_id=?2",
            params![org, user],
        )?;
        Self::audit_identity(&tx, now, org, "user_sessions_revoked", Some(user), revision)?;
        tx.commit()?;
        Ok(count as u64)
    }

    pub fn unlink_identity(
        &self,
        org: &str,
        provider: &str,
        user: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        if !valid_id(provider) || !valid_id(user) {
            return Err(StoreError::InvalidIdentity);
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = self.require_org(&tx, org, now)?;
        if tx.execute(
            "DELETE FROM identity_links WHERE org=?1 AND provider=?2 AND user_id=?3",
            params![org, provider, user],
        )? != 1
        {
            return Err(StoreError::IdentityNotFound);
        }
        tx.execute(
            "DELETE FROM identity_sessions WHERE org=?1 AND user_id=?2",
            params![org, user],
        )?;
        tx.execute(
            "DELETE FROM identity_challenges WHERE org=?1 AND provider=?2",
            params![org, provider],
        )?;
        Self::audit_identity(&tx, now, org, "identity_unlinked", Some(user), revision)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(feature = "sso")]
    pub(crate) fn sign_out(&self, org: &str, session: &str, now: i64) -> Result<(), StoreError> {
        if session.len() != 43 {
            return Ok(());
        }
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let user: Option<String> = tx
            .query_row(
                "DELETE FROM identity_sessions WHERE org=?1 AND token_hash=?2 RETURNING user_id",
                params![org, digest(session)],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(user) = user {
            let revision = match self.read_license(&tx, org) {
                Ok(terms) => terms.map_or(0, |terms| terms.revision),
                Err(StoreError::Signature(_) | StoreError::WrongScope) => 0,
                Err(error) => return Err(error),
            };
            Self::audit_identity(&tx, now, org, "session_ended", Some(&user), revision)?;
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(feature = "sso")]
    pub fn begin_sso(&self, org: &str, provider: &str, now: i64) -> Result<SsoPending, StoreError> {
        if !valid_id(provider) {
            return Err(StoreError::InvalidIdentity);
        }
        let pending = SsoPending {
            state: token()?,
            nonce: format!("_{}", token()?),
            code_verifier: token()?,
        };
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.require_org(&tx, org, now)?;
        tx.execute(
            "DELETE FROM identity_challenges WHERE expires_at<=?1",
            [now],
        )?;
        tx.execute(
            "INSERT INTO identity_challenges (org,provider,state_hash,nonce,code_verifier,expires_at) VALUES (?1,?2,?3,?4,?5,?6)",
            params![org,provider,digest(&pending.state),pending.nonce,pending.code_verifier,now.saturating_add(CHALLENGE_SECONDS)],
        )?;
        tx.commit()?;
        Ok(pending)
    }

    /// Returns a server-side challenge. Never return the PKCE verifier to a browser.
    #[cfg(feature = "sso")]
    pub fn sso_pending(
        &self,
        org: &str,
        provider: &str,
        state: &str,
        now: i64,
    ) -> Result<SsoPending, StoreError> {
        let db = self.conn()?;
        self.require_org(&db, org, now)?;
        db.query_row(
            "SELECT nonce,code_verifier FROM identity_challenges WHERE org=?1 AND provider=?2 AND state_hash=?3 AND expires_at>?4",
            params![org,provider,digest(state),now],
            |row| Ok(SsoPending { state: state.into(), nonce: row.get(0)?, code_verifier: row.get(1)? })
        ).optional()?.ok_or(StoreError::InvalidIdentity)
    }

    /// Call only after verifying the SAML/OIDC response with the matching challenge.
    #[cfg(feature = "sso")]
    pub(crate) fn finish_sso(
        &self,
        org: &str,
        provider: &str,
        state: &str,
        subject: &str,
        now: i64,
    ) -> Result<String, StoreError> {
        if !identity_text(subject) {
            return Err(StoreError::InvalidIdentity);
        }
        let session = token()?;
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = self.require_org(&tx, org, now)?;
        let license_expires = self
            .read_license(&tx, org)?
            .ok_or(StoreError::EnterpriseInactive)?
            .expires_at;
        if tx.execute(
            "DELETE FROM identity_challenges WHERE org=?1 AND provider=?2 AND state_hash=?3 AND expires_at>?4",
            params![org,provider,digest(state),now]
        )? != 1 { return Err(StoreError::InvalidIdentity); }
        let user: Option<String> = tx.query_row(
            "SELECT u.id FROM identity_links l JOIN directory_users u ON u.org=l.org AND u.id=l.user_id
              WHERE l.org=?1 AND l.provider=?2 AND l.subject=?3 AND u.active=1",
            params![org,provider,subject], |row| row.get(0)
        ).optional()?;
        let Some(user) = user else {
            tx.commit()?;
            return Err(StoreError::IdentityNotFound);
        };
        tx.execute("DELETE FROM identity_sessions WHERE expires_at<=?1", [now])?;
        tx.execute("INSERT INTO identity_sessions (org,user_id,token_hash,expires_at) VALUES (?1,?2,?3,?4)",
            params![org,user,digest(&session),now.saturating_add(SESSION_SECONDS).min(license_expires)])?;
        Self::audit_identity(&tx, now, org, "session_created", Some(&user), revision)?;
        tx.commit()?;
        Ok(session)
    }

    pub fn session_identity(
        &self,
        org: &str,
        session: &str,
        now: i64,
    ) -> Result<Option<SessionIdentity>, StoreError> {
        if session.len() != 43 {
            return Ok(None);
        }
        let mut db = self.conn()?;
        let tx = db.transaction()?;
        if let Err(error) = self.require_org(&tx, org, now) {
            return if matches!(error, StoreError::EnterpriseInactive) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        let Some((id, expires_at)): Option<(String, i64)> = tx.query_row(
            "SELECT user_id,expires_at FROM identity_sessions WHERE org=?1 AND token_hash=?2 AND expires_at>?3",
            params![org,digest(session),now], |row| Ok((row.get(0)?,row.get(1)?))
        ).optional()? else { return Ok(None); };
        let Some(user) = find_user(&tx, org, &id)?.filter(|user| user.active) else {
            return Ok(None);
        };
        let mut stmt = tx.prepare(
            "SELECT group_id FROM directory_members WHERE org=?1 AND user_id=?2 ORDER BY group_id",
        )?;
        let groups = stmt
            .query_map(params![org, id], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(Some(SessionIdentity {
            organization_id: org.into(),
            user,
            groups,
            expires_at,
        }))
    }
}
