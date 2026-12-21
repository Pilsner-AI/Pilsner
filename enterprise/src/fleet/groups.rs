use super::{PolicyRolloutResult, RolloutTarget};
use crate::{
    license::LicenseTerms,
    store::{Store, StoreError},
    valid_id,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineGroupUpdate {
    pub expected_revision: u64,
    pub license_revision: u64,
    pub machine_ids: Vec<String>,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct MachineGroup {
    pub organization_id: String,
    pub group_id: String,
    pub revision: u64,
    pub license_revision: u64,
    pub machine_ids: Vec<String>,
    pub current: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupPolicyRollout {
    pub group_revision: u64,
    pub license_revision: u64,
    pub policies: Vec<RolloutTarget>,
}

impl Store {
    pub fn set_machine_group(
        &self,
        org: &str,
        group: &str,
        update: &MachineGroupUpdate,
        now: i64,
    ) -> Result<MachineGroup, StoreError> {
        check_ids(org, group)?;
        if update.expected_revision > i64::MAX as u64
            || !(1..=i64::MAX as u64).contains(&update.license_revision)
            || update.machine_ids.len() > 100
        {
            return Err(StoreError::InvalidRollout);
        }
        let mut members = BTreeSet::new();
        for id in &update.machine_ids {
            if !valid_id(id) || !members.insert(id) {
                return Err(StoreError::InvalidRollout);
            }
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let license = self.group_license(&tx, org, now)?;
        if license.revision != update.license_revision {
            return Err(StoreError::RevisionConflict);
        }
        let current = read_group(&tx, org, group, &license)?;
        let revision = current.as_ref().map_or(0, |group| group.revision);
        if let Some(current) = current
            && current.current
            && (update.expected_revision == revision
                || update.expected_revision.checked_add(1) == Some(revision))
            && current.machine_ids.iter().eq(members.iter().copied())
        {
            return Ok(current);
        }
        if update.expected_revision != revision {
            return Err(StoreError::RevisionConflict);
        }
        for id in &members {
            if !license.machine_ids.contains(*id)
                || !tx
                    .prepare_cached(
                        "SELECT 1 FROM machines WHERE organization_id=?1 AND machine_id=?2",
                    )?
                    .exists(params![org, id])?
            {
                return Err(StoreError::EnterpriseInactive);
            }
        }
        let next = i64::try_from(revision + 1).map_err(|_| StoreError::RevisionConflict)?;
        tx.execute(
            "INSERT INTO machine_groups VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT (organization_id,group_id) DO UPDATE SET revision=excluded.revision,
                 license_revision=excluded.license_revision,member_count=excluded.member_count",
            params![
                org,
                group,
                next,
                license.revision as i64,
                members.len() as i64
            ],
        )?;
        tx.execute(
            "DELETE FROM machine_group_members WHERE organization_id=?1 AND group_id=?2",
            params![org, group],
        )?;
        for id in &members {
            tx.execute(
                "INSERT INTO machine_group_members VALUES (?1,?2,?3)",
                params![org, group, id],
            )?;
        }
        Self::audit_identity(
            &tx,
            now,
            org,
            "machine_group_changed",
            Some(group),
            next as u64,
        )?;
        tx.commit()?;
        Ok(MachineGroup {
            organization_id: org.to_owned(),
            group_id: group.to_owned(),
            revision: next as u64,
            license_revision: license.revision,
            machine_ids: members.into_iter().cloned().collect(),
            current: true,
        })
    }

    pub fn machine_group(
        &self,
        org: &str,
        group: &str,
        now: i64,
    ) -> Result<Option<MachineGroup>, StoreError> {
        check_ids(org, group)?;
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let license = self.group_license(&tx, org, now)?;
        read_group(&tx, org, group, &license)
    }

    pub fn rollout_group_policies(
        &self,
        org: &str,
        group: &str,
        batch: &GroupPolicyRollout,
        preview: bool,
        now: i64,
    ) -> Result<PolicyRolloutResult, StoreError> {
        check_ids(org, group)?;
        if !(1..=i64::MAX as u64).contains(&batch.group_revision) {
            return Err(StoreError::InvalidRollout);
        }
        self.rollout_policies_for(
            org,
            batch.license_revision,
            &batch.policies,
            Some((group, batch.group_revision)),
            preview,
            now,
        )
    }

    fn group_license(
        &self,
        db: &Connection,
        org: &str,
        now: i64,
    ) -> Result<Arc<LicenseTerms>, StoreError> {
        self.read_license(db, org)?
            .filter(|license| {
                !license.revoked && (license.not_before..license.expires_at).contains(&now)
            })
            .ok_or(StoreError::EnterpriseInactive)
    }
}

fn check_ids(org: &str, group: &str) -> Result<(), StoreError> {
    if !valid_id(org) || !valid_id(group) {
        return Err(StoreError::InvalidRollout);
    }
    Ok(())
}

pub(super) fn read_group(
    db: &Connection,
    org: &str,
    group: &str,
    license: &LicenseTerms,
) -> Result<Option<MachineGroup>, StoreError> {
    let Some((revision, license_revision, expected)) = db.query_row(
        "SELECT revision,license_revision,member_count FROM machine_groups WHERE organization_id=?1 AND group_id=?2",
        params![org, group], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
    ).optional()? else { return Ok(None) };
    let mut stmt = db.prepare_cached(
        "SELECT machine_id FROM machine_group_members WHERE organization_id=?1 AND group_id=?2 ORDER BY machine_id",
    )?;
    let machine_ids: Vec<String> = stmt
        .query_map(params![org, group], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    // Cascade removes the retired identity's membership even when its ID is re-enrolled.
    let current = license.revision == license_revision as u64
        && machine_ids.len() == expected as usize
        && machine_ids
            .iter()
            .all(|id| license.machine_ids.contains(id));
    Ok(Some(MachineGroup {
        organization_id: org.to_owned(),
        group_id: group.to_owned(),
        revision: revision as u64,
        license_revision: license_revision as u64,
        machine_ids,
        current,
    }))
}
