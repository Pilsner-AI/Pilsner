use crate::{
    store::{Store, StoreError},
    valid_id,
};
use rusqlite::{TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_TARGETS: usize = 100;
pub const MAX_ROLLOUT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRollout {
    pub license_revision: u64,
    pub policies: Vec<RolloutTarget>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RolloutTarget {
    pub machine_id: String,
    pub signed: String,
}

#[derive(Debug, Serialize)]
pub struct PolicyRolloutResult {
    pub organization_id: String,
    pub license_revision: u64,
    pub preview: bool,
    pub machines: Vec<RolloutMachine>,
}

#[derive(Debug, Serialize)]
pub struct RolloutMachine {
    pub machine_id: String,
    pub revision: u64,
    pub changed: bool,
}

impl Store {
    /// Validate one assigned, enrolled batch against the current license.
    /// A preview executes the same audit and policy checks, then rolls back.
    pub fn rollout_policies(
        &self,
        org: &str,
        batch: &PolicyRollout,
        preview: bool,
        now: i64,
    ) -> Result<PolicyRolloutResult, StoreError> {
        self.rollout_policies_for(
            org,
            batch.license_revision,
            &batch.policies,
            None,
            preview,
            now,
        )
    }

    pub(super) fn rollout_policies_for(
        &self,
        org: &str,
        license_revision: u64,
        policies: &[RolloutTarget],
        group: Option<(&str, u64)>,
        preview: bool,
        now: i64,
    ) -> Result<PolicyRolloutResult, StoreError> {
        if !valid_id(org)
            || !(1..=i64::MAX as u64).contains(&license_revision)
            || !(1..=MAX_TARGETS).contains(&policies.len())
        {
            return Err(StoreError::InvalidRollout);
        }
        let mut bytes = 0usize;
        let mut targets = BTreeMap::new();
        for target in policies {
            bytes = bytes.saturating_add(target.signed.len());
            if bytes > MAX_ROLLOUT_BYTES
                || !valid_id(&target.machine_id)
                || target.signed.is_empty()
                || targets
                    .insert(target.machine_id.as_str(), target.signed.as_str())
                    .is_some()
            {
                return Err(StoreError::InvalidRollout);
            }
        }
        let verified = targets
            .into_iter()
            .map(|(machine, signed)| {
                let policy = self.policy.verify(signed)?;
                if policy.organization_id != org || policy.machine_id != machine {
                    return Err(StoreError::WrongScope);
                }
                if policy.license_revision != license_revision {
                    return Err(StoreError::RevisionConflict);
                }
                Ok((machine, signed, policy))
            })
            .collect::<Result<Vec<_>, StoreError>>()?;

        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let license = self
            .read_license(&tx, org)?
            .filter(|license| {
                !license.revoked && (license.not_before..license.expires_at).contains(&now)
            })
            .ok_or(StoreError::EnterpriseInactive)?;
        if license.revision != license_revision {
            return Err(StoreError::RevisionConflict);
        }
        if let Some((id, revision)) = group {
            let group = super::groups::read_group(&tx, org, id, &license)?
                .ok_or(StoreError::RevisionConflict)?;
            if !group.current
                || group.revision != revision
                || !group
                    .machine_ids
                    .iter()
                    .map(String::as_str)
                    .eq(verified.iter().map(|target| target.0))
            {
                return Err(StoreError::RevisionConflict);
            }
        }
        let mut machines = Vec::with_capacity(verified.len());
        for (machine, signed, policy) in verified {
            if policy.license_id != license.license_id {
                return Err(StoreError::WrongScope);
            }
            if !license.machine_ids.contains(machine)
                || !tx
                    .prepare_cached(
                        "SELECT 1 FROM machines WHERE organization_id=?1 AND machine_id=?2",
                    )?
                    .exists(params![org, machine])?
            {
                return Err(StoreError::EnterpriseInactive);
            }
            let changed = self.install_policy_in(&tx, signed, &policy, &license, now)?;
            machines.push(RolloutMachine {
                machine_id: machine.to_owned(),
                revision: policy.revision,
                changed,
            });
        }
        if preview {
            tx.rollback()?;
        } else {
            tx.commit()?;
        }
        Ok(PolicyRolloutResult {
            organization_id: org.to_owned(),
            license_revision,
            preview,
            machines,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::{GroupPolicyRollout, MachineGroupUpdate};
    use crate::{
        Domain,
        license::{LicenseTerms, LicenseVerifier},
        policy::{PolicyLease, PolicyVerifier},
        signed_envelope, signing_message,
    };
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    const NOW: i64 = 1_000;
    const ORG: &str = "rollout-test";

    #[test]
    fn group_rollout_requires_exact_current_enrollment_and_revision() {
        let (_dir, store, key) = fixture();
        let update = |revision, ids: &[&str]| MachineGroupUpdate {
            expected_revision: revision,
            license_revision: 2,
            machine_ids: ids.iter().map(|id| (*id).into()).collect(),
        };
        let apply = |revision, ids: &[&str]| GroupPolicyRollout {
            group_revision: revision,
            license_revision: 2,
            policies: ids.iter().map(|&id| target(&key, id, 5)).collect(),
        };
        let count = || {
            store
                .conn()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM audit WHERE kind='machine_group_changed'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        let first = store
            .set_machine_group(ORG, "canary", &update(0, &["b", "a"]), NOW)
            .unwrap();
        assert_eq!(first.machine_ids, ["a", "b"]);
        assert_eq!(
            store
                .set_machine_group(ORG, "canary", &update(0, &["a", "b"]), NOW)
                .unwrap(),
            first
        );
        assert_eq!(count(), 1);
        assert!(matches!(
            store.set_machine_group(ORG, "canary", &update(0, &["a"]), NOW),
            Err(StoreError::RevisionConflict)
        ));
        assert!(matches!(
            store.set_machine_group(ORG, "canary", &update(1, &["a", "a"]), NOW),
            Err(StoreError::InvalidRollout)
        ));
        assert!(matches!(
            store.set_machine_group(ORG, "canary", &update(1, &["unenrolled"]), NOW),
            Err(StoreError::EnterpriseInactive)
        ));
        assert!(matches!(
            store.rollout_group_policies(ORG, "canary", &apply(1, &["a"]), false, NOW),
            Err(StoreError::RevisionConflict)
        ));
        assert!(
            store
                .rollout_group_policies(ORG, "canary", &apply(1, &["a", "b"]), true, NOW)
                .unwrap()
                .preview
        );
        assert_eq!(persisted(&store), (vec![], 0));
        assert!(store.reset_enrollment(ORG, "a", NOW).unwrap());
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO machines VALUES (?1,'a','unused',?2)",
                params![ORG, NOW],
            )
            .unwrap();
        let stale = store.machine_group(ORG, "canary", NOW).unwrap().unwrap();
        assert!(!stale.current);
        assert!(matches!(
            store.rollout_group_policies(ORG, "canary", &apply(1, &["a", "b"]), false, NOW),
            Err(StoreError::RevisionConflict)
        ));
        assert!(matches!(
            store.set_machine_group(ORG, "canary", &update(0, &["a", "b"]), NOW),
            Err(StoreError::RevisionConflict)
        ));
        let second = store
            .set_machine_group(ORG, "canary", &update(1, &["a", "b"]), NOW)
            .unwrap();
        assert_eq!(second.revision, 2);
        let committed = store
            .rollout_group_policies(ORG, "canary", &apply(2, &["b", "a"]), false, NOW)
            .unwrap();
        assert!(committed.machines.iter().all(|machine| machine.changed));
        let empty = store
            .set_machine_group(ORG, "canary", &update(2, &[]), NOW)
            .unwrap();
        assert!(empty.current && empty.machine_ids.is_empty());
        assert!(matches!(
            store.rollout_group_policies(ORG, "canary", &apply(3, &["a", "b"]), false, NOW),
            Err(StoreError::RevisionConflict)
        ));
        assert_eq!(count(), 3);
        assert!(matches!(
            store.machine_group(ORG, "canary", NOW + 100),
            Err(StoreError::EnterpriseInactive)
        ));
    }

    fn sign(key: &SigningKey, domain: Domain, body: &impl Serialize) -> String {
        let payload = serde_json::to_vec(body).unwrap();
        let signature = key.sign(&signing_message(domain, "test", &payload).unwrap());
        signed_envelope("test", &payload, &signature.to_bytes()).unwrap()
    }

    fn fixture() -> (tempfile::TempDir, Store, SigningKey) {
        let dir = tempfile::tempdir().unwrap();
        let key = SigningKey::from_bytes(&[42; 32]);
        let keys = || BTreeMap::from([("test".into(), key.verifying_key().to_bytes())]);
        let store = Store::open(
            dir.path().join("fleet.db"),
            LicenseVerifier::new(keys()).unwrap(),
            PolicyVerifier::new(keys(), None).unwrap(),
        )
        .unwrap();
        store
            .install_license(
                ORG,
                &sign(
                    &key,
                    Domain::License,
                    &LicenseTerms {
                        schema: 1,
                        license_id: "test-license".into(),
                        organization_id: ORG.into(),
                        revision: 2,
                        not_before: NOW,
                        expires_at: NOW + 100,
                        max_machines: 4,
                        machine_ids: ["a", "b", "unenrolled"]
                            .map(str::to_owned)
                            .into_iter()
                            .collect(),
                        revoked: false,
                    },
                ),
                NOW,
            )
            .unwrap();
        for machine in ["a", "b", "unassigned"] {
            store
                .conn()
                .unwrap()
                .execute(
                    "INSERT INTO machines VALUES (?1,?2,?3,?4)",
                    params![ORG, machine, "unused", NOW],
                )
                .unwrap();
        }
        (dir, store, key)
    }

    fn target(key: &SigningKey, id: &str, revision: u64) -> RolloutTarget {
        let lease = PolicyLease {
            schema: 1,
            organization_id: ORG.into(),
            machine_id: id.into(),
            license_id: "test-license".into(),
            license_revision: 2,
            revision,
            issued_at: NOW,
            expires_at: NOW + 40,
            rules: vec![],
            restrictions: vec![],
        };
        RolloutTarget {
            machine_id: id.into(),
            signed: sign(key, Domain::PolicyLease, &lease),
        }
    }

    fn batch(policies: Vec<RolloutTarget>) -> PolicyRollout {
        PolicyRollout {
            license_revision: 2,
            policies,
        }
    }

    fn persisted(store: &Store) -> (Vec<(String, u64)>, i64) {
        let conn = store.conn().unwrap();
        let revisions = ["a", "b"]
            .into_iter()
            .filter_map(|id| {
                store
                    .read_policy(&conn, ORG, id)
                    .unwrap()
                    .map(|lease| (id.to_owned(), lease.revision))
            })
            .collect();
        let audit = conn
            .query_row(
                "SELECT count(*) FROM audit WHERE kind='policy_installed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (revisions, audit)
    }

    #[test]
    fn preview_matches_apply_and_retries_do_not_add_audit_events() {
        let (_dir, store, key) = fixture();
        let original = batch(vec![target(&key, "b", 5), target(&key, "a", 4)]);
        let predicted = store.rollout_policies(ORG, &original, true, NOW).unwrap();
        assert_eq!(persisted(&store), (vec![], 0));
        assert_eq!(
            serde_json::to_value(predicted).unwrap(),
            json!({
                "organization_id":ORG,"license_revision":2,"preview":true,"machines":[
                    {"machine_id":"a","revision":4,"changed":true},
                    {"machine_id":"b","revision":5,"changed":true},
                ]
            })
        );
        let applied = store.rollout_policies(ORG, &original, false, NOW).unwrap();
        assert!(!applied.preview && applied.machines.iter().all(|m| m.changed));
        assert_eq!(
            persisted(&store),
            (vec![("a".into(), 4), ("b".into(), 5)], 2)
        );
        let replay = store.rollout_policies(ORG, &original, false, NOW).unwrap();
        assert!(replay.machines.iter().all(|m| !m.changed));
        assert_eq!(persisted(&store).1, 2);
        let mix = batch(vec![target(&key, "a", 4), target(&key, "b", 6)]);
        let preview = store.rollout_policies(ORG, &mix, true, NOW).unwrap();
        assert!(!preview.machines[0].changed && preview.machines[1].changed);
        assert_eq!(persisted(&store).1, 2);
    }

    #[test]
    fn stale_invalid_or_ineligible_target_never_changes_an_earlier_machine() {
        let (_dir, store, key) = fixture();
        store
            .rollout_policies(ORG, &batch(vec![target(&key, "b", 5)]), false, NOW)
            .unwrap();
        let stale = batch(vec![target(&key, "a", 4), target(&key, "b", 4)]);
        let mut mismatched = target(&key, "b", 8);
        mismatched.machine_id = "a".into();
        let wrong = batch(vec![mismatched]);
        let mut stale_license = batch(vec![target(&key, "a", 4)]);
        stale_license.license_revision = 1;
        let invalid_signature = batch(vec![
            target(&key, "a", 4),
            RolloutTarget {
                machine_id: "b".into(),
                signed: "invalid".into(),
            },
        ]);
        for preview in [false, true] {
            assert!(matches!(
                store.rollout_policies(ORG, &stale, preview, NOW),
                Err(StoreError::RevisionConflict)
            ));
            assert!(matches!(
                store.rollout_policies(ORG, &stale_license, preview, NOW),
                Err(StoreError::RevisionConflict)
            ));
            assert!(matches!(
                store.rollout_policies(ORG, &wrong, preview, NOW),
                Err(StoreError::WrongScope)
            ));
            assert!(matches!(
                store.rollout_policies(ORG, &invalid_signature, preview, NOW),
                Err(StoreError::Signature(_))
            ));
            for id in ["unenrolled", "unassigned"] {
                let denied = batch(vec![target(&key, "a", 4), target(&key, id, 6)]);
                assert!(matches!(
                    store.rollout_policies(ORG, &denied, preview, NOW),
                    Err(StoreError::EnterpriseInactive)
                ));
            }
            assert_eq!(persisted(&store), (vec![("b".into(), 5)], 1));
        }
        assert!(matches!(
            store.rollout_policies(ORG, &batch(vec![]), false, NOW),
            Err(StoreError::InvalidRollout)
        ));
        let duplicate = batch(vec![target(&key, "a", 4), target(&key, "a", 5)]);
        assert!(matches!(
            store.rollout_policies(ORG, &duplicate, false, NOW),
            Err(StoreError::InvalidRollout)
        ));
        let too_large = batch(vec![RolloutTarget {
            machine_id: "a".into(),
            signed: "x".repeat(MAX_ROLLOUT_BYTES + 1),
        }]);
        assert!(matches!(
            store.rollout_policies(ORG, &too_large, true, NOW),
            Err(StoreError::InvalidRollout)
        ));
        assert!(
            serde_json::from_value::<PolicyRollout>(json!({"license_revision":2,"policies":[
                {"machine_id":"a","signed":"document","secret":"extra"}
            ]}))
            .is_err()
        );
    }

    #[test]
    fn audit_capacity_failure_rolls_back_policies_and_partial_audit_in_preview_and_apply() {
        let (_dir, store, key) = fixture();
        store
            .configure_audit_outbox(ORG, 2, &["required".into()])
            .unwrap();
        let batch = batch(vec![target(&key, "a", 4), target(&key, "b", 5)]);
        for preview in [true, false] {
            assert!(matches!(
                store.rollout_policies(ORG, &batch, preview, NOW),
                Err(StoreError::AuditCapacity)
            ));
            assert_eq!(persisted(&store), (vec![], 0));
        }
        store
            .configure_audit_outbox(ORG, 3, &["required".into()])
            .unwrap();
        store.rollout_policies(ORG, &batch, false, NOW).unwrap();
        assert_eq!(persisted(&store).1, 2);
        assert!(
            store
                .rollout_policies(ORG, &batch, false, NOW)
                .unwrap()
                .machines
                .iter()
                .all(|m| !m.changed)
        );
    }
}
