use crate::{
    license::LicenseTerms,
    policy::{PolicyLease, PolicyVerifier},
    store::{Store, StoreError, lease_matches_license},
    valid_id,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const LIMIT: usize = 100;

#[derive(Debug, Serialize)]
pub struct PolicyHistory {
    pub organization_id: String,
    pub machine_id: String,
    pub current_revision: Option<u64>,
    pub revisions: Vec<PolicyRevision>,
    pub next_before: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct PolicyRevision {
    pub revision: u64,
    pub license_revision: u64,
    pub issued_at: i64,
    pub expires_at: i64,
    pub installed_at: Option<i64>,
    pub rule_count: u32,
    pub restriction_count: u32,
    pub restored_from: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRollback {
    pub expected_revision: u64,
    pub source_revision: u64,
    pub signed: String,
}

#[derive(Debug, Serialize)]
pub struct PolicyRollbackResult {
    pub organization_id: String,
    pub machine_id: String,
    pub source_revision: u64,
    pub revision: u64,
    pub preview: bool,
    pub changed: bool,
}

pub(crate) fn backfill_policy_history(
    tx: &Transaction<'_>,
    verifier: &PolicyVerifier,
) -> Result<(), StoreError> {
    let mut stmt = tx.prepare("SELECT organization_id,machine_id,signed FROM policies")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let (org, machine, signed): (String, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?);
        if let Ok(lease) = verifier.verify(&signed)
            && lease.organization_id == org
            && lease.machine_id == machine
        {
            record_policy_history(tx, &lease, &signed, None)?;
        }
    }
    Ok(())
}

pub(crate) fn record_policy_history(
    tx: &Transaction<'_>,
    policy: &PolicyLease,
    signed: &str,
    installed_at: Option<i64>,
) -> Result<(), StoreError> {
    let org = policy.organization_id.as_str();
    let machine = policy.machine_id.as_str();
    tx.execute(
        "INSERT INTO policy_history(organization_id,machine_id,revision,license_revision,issued_at,expires_at,
                 installed_at,rule_count,restriction_count,signed) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![org,machine,policy.revision as i64,policy.license_revision as i64,policy.issued_at,
            policy.expires_at,installed_at,policy.rules.len() as i64,policy.restrictions.len() as i64,signed],
    )?;
    tx.execute(
        "DELETE FROM policy_history WHERE organization_id=?1 AND machine_id=?2 AND revision <
             (SELECT revision FROM policy_history WHERE organization_id=?1 AND machine_id=?2
              ORDER BY revision DESC LIMIT 1 OFFSET ?3)",
        params![org, machine, (LIMIT - 1) as i64],
    )?;
    Ok(())
}

impl Store {
    pub fn policy_history(
        &self,
        org: &str,
        machine: &str,
        before: Option<u64>,
        limit: usize,
        now: i64,
    ) -> Result<PolicyHistory, StoreError> {
        check_ids(org, machine)?;
        if before.is_some_and(|before| !valid_revision(before)) || !(1..=LIMIT).contains(&limit) {
            return Err(StoreError::InvalidPaging);
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        self.enrolled_policy_license(&tx, org, machine, now)?;
        let current_revision = self
            .read_policy(&tx, org, machine)?
            .map(|lease| lease.revision);
        let mut stmt = tx.prepare_cached(
            "SELECT revision,license_revision,issued_at,expires_at,installed_at,rule_count,restriction_count,restored_from
             FROM policy_history WHERE organization_id=?1 AND machine_id=?2 AND (?3 IS NULL OR revision<?3)
             ORDER BY revision DESC LIMIT ?4",
        )?;
        let mut revisions = stmt
            .query_map(
                params![org, machine, before.map(|n| n as i64), (limit + 1) as i64],
                |row| {
                    Ok(PolicyRevision {
                        revision: row.get::<_, i64>(0)? as u64,
                        license_revision: row.get::<_, i64>(1)? as u64,
                        issued_at: row.get(2)?,
                        expires_at: row.get(3)?,
                        installed_at: row.get(4)?,
                        rule_count: row.get(5)?,
                        restriction_count: row.get(6)?,
                        restored_from: row.get::<_, Option<i64>>(7)?.map(|n| n as u64),
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next_before = if revisions.len() > limit {
            revisions.pop();
            revisions.last().map(|entry| entry.revision)
        } else {
            None
        };
        Ok(PolicyHistory {
            organization_id: org.to_owned(),
            machine_id: machine.to_owned(),
            current_revision,
            revisions,
            next_before,
        })
    }

    pub fn rollback_policy(
        &self,
        org: &str,
        machine: &str,
        request: &PolicyRollback,
        preview: bool,
        now: i64,
    ) -> Result<PolicyRollbackResult, StoreError> {
        check_ids(org, machine)?;
        if !valid_revision(request.expected_revision)
            || !valid_revision(request.source_revision)
            || request.signed.is_empty()
            || request.signed.len() > crate::MAX_SIGNED_DOCUMENT_BYTES
        {
            return Err(StoreError::InvalidRollout);
        }
        let incoming = self.policy.verify(&request.signed)?;
        if incoming.organization_id != org || incoming.machine_id != machine {
            return Err(StoreError::WrongScope);
        }
        if request.source_revision >= request.expected_revision
            || incoming.revision <= request.expected_revision
        {
            return Err(StoreError::RevisionConflict);
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let license = self.enrolled_policy_license(&tx, org, machine, now)?;
        if incoming.license_id != license.license_id
            || incoming.license_revision != license.revision
        {
            return Err(StoreError::RevisionConflict);
        }
        if !lease_matches_license(&incoming, &license, now) {
            return Err(StoreError::LeaseOutOfBounds);
        }
        let current = self
            .read_policy(&tx, org, machine)?
            .ok_or(StoreError::RevisionConflict)?;
        let changed = if current.revision == request.expected_revision {
            let source: String = tx.query_row(
                "SELECT signed FROM policy_history WHERE organization_id=?1 AND machine_id=?2 AND revision=?3",
                params![org,machine,request.source_revision as i64], |row| row.get(0),
            ).optional()?.ok_or(StoreError::RevisionConflict)?;
            let source = self.policy.verify(&source)?;
            if source.organization_id != org
                || source.machine_id != machine
                || source.license_id != license.license_id
                || source.revision != request.source_revision
                || incoming.rules != source.rules
                || incoming.restrictions != source.restrictions
            {
                return Err(StoreError::RevisionConflict);
            }
            self.install_policy_in(&tx, &request.signed, &incoming, &license, now)?;
            tx.execute(
                "UPDATE policy_history SET restored_from=?4,restore_expected_revision=?5
                 WHERE organization_id=?1 AND machine_id=?2 AND revision=?3",
                params![
                    org,
                    machine,
                    incoming.revision as i64,
                    request.source_revision as i64,
                    request.expected_revision as i64
                ],
            )?;
            Self::audit(
                &tx,
                now,
                org,
                Some(machine),
                "policy_restored",
                incoming.revision,
            )?;
            tx.execute(
                "INSERT INTO audit_targets(sequence,object_id)
                 SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM audit_policies WHERE org=?3 AND redact_identifiers)",
                params![tx.last_insert_rowid(),request.source_revision.to_string(),org],
            )?;
            true
        } else {
            if current != incoming || !tx.prepare_cached(
                "SELECT 1 FROM policy_history WHERE organization_id=?1 AND machine_id=?2 AND revision=?3
                 AND restored_from=?4 AND restore_expected_revision=?5 AND signed=?6",
            )?.exists(params![org,machine,incoming.revision as i64,request.source_revision as i64,request.expected_revision as i64,request.signed])? {
                return Err(StoreError::RevisionConflict);
            }
            false
        };
        if preview {
            tx.rollback()?;
        } else {
            tx.commit()?;
        }
        Ok(PolicyRollbackResult {
            organization_id: org.to_owned(),
            machine_id: machine.to_owned(),
            source_revision: request.source_revision,
            revision: incoming.revision,
            preview,
            changed,
        })
    }

    fn enrolled_policy_license(
        &self,
        db: &Connection,
        org: &str,
        machine: &str,
        now: i64,
    ) -> Result<Arc<LicenseTerms>, StoreError> {
        let license = self
            .read_license(db, org)?
            .ok_or(StoreError::EnterpriseInactive)?;
        if !license.status(org, machine, now).is_enterprise()
            || !db
                .prepare_cached(
                    "SELECT 1 FROM machines WHERE organization_id=?1 AND machine_id=?2",
                )?
                .exists(params![org, machine])?
        {
            return Err(StoreError::EnterpriseInactive);
        }
        Ok(license)
    }
}

fn check_ids(org: &str, machine: &str) -> Result<(), StoreError> {
    if !valid_id(org) || !valid_id(machine) {
        return Err(StoreError::InvalidRollout);
    }
    Ok(())
}

fn valid_revision(value: u64) -> bool {
    (1..=i64::MAX as u64).contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Domain,
        license::LicenseVerifier,
        policy::{Effect, Rule},
        signed_envelope, signing_message,
    };
    use ed25519_dalek::{Signer, SigningKey};
    use std::{
        collections::{BTreeMap, BTreeSet},
        path::Path,
    };

    const ORG: &str = "test-org";
    const MACHINE: &str = "machine";
    const NOW: i64 = 1000;

    fn open(path: &Path, key: &SigningKey) -> Store {
        let map = || BTreeMap::from([("key".into(), key.verifying_key().to_bytes())]);
        Store::open(
            path,
            LicenseVerifier::new(map()).unwrap(),
            PolicyVerifier::new(map(), None).unwrap(),
        )
        .unwrap()
    }

    fn sign(key: &SigningKey, domain: Domain, body: &impl Serialize) -> String {
        let payload = serde_json::to_vec(body).unwrap();
        let signature = key.sign(&signing_message(domain, "key", &payload).unwrap());
        signed_envelope("key", &payload, &signature.to_bytes()).unwrap()
    }

    fn license(store: &Store, key: &SigningKey) {
        let license = LicenseTerms {
            schema: 1,
            license_id: "license".into(),
            organization_id: ORG.into(),
            revision: 1,
            not_before: NOW,
            expires_at: NOW + 100,
            max_machines: 1,
            machine_ids: BTreeSet::from([MACHINE.into()]),
            revoked: false,
        };
        store
            .install_license(ORG, &sign(key, Domain::License, &license), NOW)
            .unwrap();
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO machines VALUES (?1,?2,'fixture',?3)",
                params![ORG, MACHINE, NOW],
            )
            .unwrap();
    }

    fn policy(key: &SigningKey, revision: u64, effect: Effect) -> String {
        sign(
            key,
            Domain::PolicyLease,
            &PolicyLease {
                schema: 1,
                organization_id: ORG.into(),
                machine_id: MACHINE.into(),
                license_id: "license".into(),
                license_revision: 1,
                revision,
                issued_at: NOW,
                expires_at: NOW + 20,
                rules: vec![Rule {
                    subject: "fixture".into(),
                    action: "workspace_create".into(),
                    resource: "*".into(),
                    effect,
                }],
                restrictions: vec![],
            },
        )
    }

    #[test]
    fn preview_restore_replay_and_upgrade_history_are_durable() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("store.db");
        let key = SigningKey::from_bytes(&[41; 32]);
        let store = open(&path, &key);
        license(&store, &key);
        let first = policy(&key, 1, Effect::Deny);
        store.install_policy(ORG, MACHINE, &first, NOW).unwrap();
        store
            .conn()
            .unwrap()
            .execute("DROP TABLE policy_history", [])
            .unwrap();
        drop(store);
        let store = open(&path, &key);
        let backfilled = store.policy_history(ORG, MACHINE, None, 10, NOW).unwrap();
        assert_eq!(backfilled.revisions[0].revision, 1);
        assert_eq!(backfilled.revisions[0].installed_at, None);
        store
            .install_policy(ORG, MACHINE, &policy(&key, 2, Effect::Allow), NOW)
            .unwrap();
        let mut request = PolicyRollback {
            expected_revision: 2,
            source_revision: 1,
            signed: policy(&key, 3, Effect::Allow),
        };
        assert!(matches!(
            store.rollback_policy(ORG, MACHINE, &request, false, NOW),
            Err(StoreError::RevisionConflict)
        ));
        request.signed = policy(&key, 3, Effect::Deny);
        assert!(
            store
                .rollback_policy(ORG, MACHINE, &request, true, NOW)
                .unwrap()
                .changed
        );
        assert_eq!(
            store
                .policy_history(ORG, MACHINE, None, 10, NOW)
                .unwrap()
                .current_revision,
            Some(2)
        );
        assert!(
            store
                .rollback_policy(ORG, MACHINE, &request, false, NOW)
                .unwrap()
                .changed
        );
        drop(store);
        let store = open(&path, &key);
        assert!(
            !store
                .rollback_policy(ORG, MACHINE, &request, false, NOW)
                .unwrap()
                .changed
        );
        let page = store.policy_history(ORG, MACHINE, None, 1, NOW).unwrap();
        assert_eq!(page.current_revision, Some(3));
        assert_eq!(page.next_before, Some(3));
        assert_eq!(page.revisions[0].restored_from, Some(1));
        assert_eq!(page.revisions[0].installed_at, Some(NOW));
        let rows = store
            .policy_history(ORG, MACHINE, page.next_before, 10, NOW)
            .unwrap()
            .revisions;
        assert_eq!(
            rows.iter().map(|row| row.revision).collect::<Vec<_>>(),
            [2, 1]
        );
        assert!(matches!(
            store.install_policy(ORG, MACHINE, &first, NOW),
            Err(StoreError::RevisionConflict)
        ));
        let audits = store.audit_events(ORG, 0, 100).unwrap();
        let restored = audits
            .iter()
            .filter(|event| event.kind == "policy_restored")
            .collect::<Vec<_>>();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].object_id.as_deref(), Some("1"));
        store.reset_enrollment(ORG, MACHINE, NOW).unwrap();
        assert!(matches!(
            store.rollback_policy(ORG, MACHINE, &request, false, NOW),
            Err(StoreError::EnterpriseInactive)
        ));
    }

    #[test]
    fn retention_keeps_only_the_latest_hundred_revisions() {
        let temp = tempfile::tempdir().unwrap();
        let key = SigningKey::from_bytes(&[42; 32]);
        let store = open(&temp.path().join("store.db"), &key);
        license(&store, &key);
        for revision in 1..=102 {
            store
                .install_policy(ORG, MACHINE, &policy(&key, revision, Effect::Deny), NOW)
                .unwrap();
        }
        let page = store.policy_history(ORG, MACHINE, None, 100, NOW).unwrap();
        assert_eq!(page.revisions.len(), 100);
        assert_eq!(page.revisions.first().unwrap().revision, 102);
        assert_eq!(page.revisions.last().unwrap().revision, 3);
        assert_eq!(page.next_before, None);
        let pruned = PolicyRollback {
            expected_revision: 102,
            source_revision: 2,
            signed: policy(&key, 103, Effect::Deny),
        };
        assert!(matches!(
            store.rollback_policy(ORG, MACHINE, &pruned, false, NOW),
            Err(StoreError::RevisionConflict)
        ));
    }
}
