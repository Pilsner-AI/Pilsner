use crate::{
    store::{Store, StoreError, lease_matches_license},
    valid_id,
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::ops::Bound;

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct FleetInventory {
    pub organization_id: String,
    pub license_revision: u64,
    pub expires_at: i64,
    pub max_machines: u32,
    pub assigned: usize,
    pub enrolled: usize,
    pub machines: Vec<FleetMachine>,
    pub next_after: Option<String>,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct FleetMachine {
    pub machine_id: String,
    pub enrolled_at: Option<i64>,
    pub policy_revision: Option<u64>,
    pub policy_expires_at: Option<i64>,
    pub last_fetch_at: Option<i64>,
    pub last_fetched_license_revision: Option<u64>,
    pub last_fetched_policy_revision: Option<u64>,
    pub state: FleetMachineState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetMachineState {
    Unenrolled,
    Unavailable,
    Pending,
    Served,
}

impl Store {
    /// Read licensed machine slots, enrollment and policy delivery in one snapshot.
    pub fn fleet_inventory(
        &self,
        org: &str,
        after: Option<&str>,
        limit: usize,
        now: i64,
    ) -> Result<FleetInventory, StoreError> {
        if !(1..=100).contains(&limit) || after.is_some_and(|value| !valid_id(value)) {
            return Err(StoreError::InvalidPaging);
        }
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        let license = match self.read_license(&tx, org) {
            Ok(Some(license))
                if !license.revoked && (license.not_before..license.expires_at).contains(&now) =>
            {
                license
            }
            Ok(_) | Err(StoreError::Signature(_) | StoreError::WrongScope) => {
                return Err(StoreError::EnterpriseInactive);
            }
            Err(error) => return Err(error),
        };
        let enrolled = {
            let mut stmt =
                tx.prepare_cached("SELECT machine_id FROM machines WHERE organization_id=?1")?;
            let mut rows = stmt.query([org])?;
            let mut enrolled = 0;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                if license.machine_ids.contains(&id) {
                    enrolled += 1;
                }
            }
            enrolled
        };
        let mut ids = license.machine_ids.range::<str, _>((
            after.map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
        ));
        let mut machines = Vec::with_capacity(limit);
        let next_after = {
            let mut stmt = tx.prepare_cached(
                "SELECT m.enrolled_at,f.fetched_at,f.license_revision,f.policy_revision
                 FROM machines m LEFT JOIN machine_policy_fetches f USING (organization_id,machine_id)
                 WHERE m.organization_id=?1 AND m.machine_id=?2",
            )?;
            for id in ids.by_ref().take(limit) {
                let row = stmt
                    .query_row(params![org, id], |row| {
                        Ok((
                            Some(row.get(0)?),
                            row.get(1)?,
                            row.get::<_, Option<i64>>(2)?
                                .map(|revision| revision as u64),
                            row.get::<_, Option<i64>>(3)?
                                .map(|revision| revision as u64),
                        ))
                    })
                    .optional()?;
                let (
                    enrolled_at,
                    last_fetch_at,
                    last_fetched_license_revision,
                    last_fetched_policy_revision,
                ) = row.unwrap_or_default();
                let policy = if enrolled_at.is_some() {
                    match self.read_policy(&tx, org, id) {
                        Ok(policy) => {
                            policy.filter(|lease| lease_matches_license(lease, &license, now))
                        }
                        Err(StoreError::Signature(_) | StoreError::WrongScope) => None,
                        Err(error) => return Err(error),
                    }
                } else {
                    None
                };
                let policy_revision = policy.as_ref().map(|lease| lease.revision);
                let state = match (enrolled_at, policy_revision) {
                    (None, _) => FleetMachineState::Unenrolled,
                    (_, None) => FleetMachineState::Unavailable,
                    (_, Some(revision))
                        if last_fetched_license_revision == Some(license.revision)
                            && last_fetched_policy_revision == Some(revision) =>
                    {
                        FleetMachineState::Served
                    }
                    _ => FleetMachineState::Pending,
                };
                machines.push(FleetMachine {
                    machine_id: id.clone(),
                    enrolled_at,
                    policy_revision,
                    policy_expires_at: policy.map(|lease| lease.expires_at),
                    last_fetch_at,
                    last_fetched_license_revision,
                    last_fetched_policy_revision,
                    state,
                });
            }
            ids.next()
                .and_then(|_| machines.last().map(|machine| machine.machine_id.clone()))
        };
        tx.commit()?;
        Ok(FleetInventory {
            organization_id: org.to_owned(),
            license_revision: license.revision,
            expires_at: license.expires_at,
            max_machines: license.max_machines,
            assigned: license.machine_ids.len(),
            enrolled,
            machines,
            next_after,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Domain,
        fleet::MachineProof,
        license::{LicenseTerms, LicenseVerifier},
        policy::{PolicyLease, PolicyVerifier},
        signed_envelope, signing_message,
    };
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    const ORG: &str = "test-fleet";
    const NOW: i64 = 1000;

    fn open(path: &std::path::Path, signer: &SigningKey) -> Store {
        let keys = || BTreeMap::from([("fixture".into(), signer.verifying_key().to_bytes())]);
        Store::open(
            path,
            LicenseVerifier::new(keys()).unwrap(),
            PolicyVerifier::new(keys(), None).unwrap(),
        )
        .unwrap()
    }

    fn sign(signer: &SigningKey, domain: Domain, value: &impl Serialize) -> String {
        let payload = serde_json::to_vec(value).unwrap();
        let signature = signer.sign(&signing_message(domain, "fixture", &payload).unwrap());
        signed_envelope("fixture", &payload, &signature.to_bytes()).unwrap()
    }

    fn license(store: &Store, signer: &SigningKey, revision: u64, ids: &[&str], revoked: bool) {
        let terms = LicenseTerms {
            schema: 1,
            license_id: "fixture-license".into(),
            organization_id: ORG.into(),
            revision,
            not_before: NOW,
            expires_at: NOW + 100,
            max_machines: 12,
            machine_ids: ids.iter().map(|id| (*id).into()).collect(),
            revoked,
        };
        store
            .install_license(ORG, &sign(signer, Domain::License, &terms), NOW)
            .unwrap();
    }

    fn enroll(store: &Store, id: &str, signer: &SigningKey) {
        let key = signer
            .verifying_key()
            .to_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO machines VALUES (?1,?2,?3,?4)",
                params![ORG, id, key, NOW],
            )
            .unwrap();
    }

    fn policy(
        store: &Store,
        signer: &SigningKey,
        id: &str,
        license_revision: u64,
        revision: u64,
        expires_at: i64,
    ) {
        let lease = PolicyLease {
            schema: 1,
            organization_id: ORG.into(),
            machine_id: id.into(),
            license_id: "fixture-license".into(),
            license_revision,
            revision,
            issued_at: NOW,
            expires_at,
            rules: vec![],
            restrictions: vec![],
        };
        store
            .install_policy(ORG, id, &sign(signer, Domain::PolicyLease, &lease), NOW)
            .unwrap();
    }

    #[test]
    fn paginates_signed_slots_and_reports_current_served_state_after_restart() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("fleet.db");
        let signer = SigningKey::from_bytes(&[61; 32]);
        let machine = SigningKey::from_bytes(&[63; 32]);
        let store = open(&path, &signer);
        license(&store, &signer, 1, &["d", "a", "c", "b"], false);
        for id in ["b", "c", "d"] {
            enroll(&store, id, &machine);
        }
        policy(&store, &signer, "c", 1, 11, NOW + 20);
        policy(&store, &signer, "d", 1, 12, NOW + 20);
        let no_policy = MachineProof::sign(ORG, "b", &machine, NOW + 1).unwrap();
        assert!(
            store
                .fetch_machine_policy(ORG, "b", &no_policy, NOW + 1)
                .unwrap()
                .signed_policy
                .is_none()
        );
        let proof = MachineProof::sign(ORG, "d", &machine, NOW + 1).unwrap();
        assert!(
            store
                .fetch_machine_policy(ORG, "d", &proof, NOW + 1)
                .unwrap()
                .signed_policy
                .is_some()
        );
        assert!(matches!(
            store.fetch_machine_policy(ORG, "d", &proof, NOW + 2),
            Err(StoreError::InvalidMachineProof)
        ));
        let wrong = MachineProof::sign(ORG, "c", &signer, NOW + 2).unwrap();
        assert!(matches!(
            store.fetch_machine_policy(ORG, "c", &wrong, NOW + 2),
            Err(StoreError::InvalidMachineProof)
        ));
        drop(store);

        let store = open(&path, &signer);
        let first = store.fleet_inventory(ORG, None, 2, NOW + 2).unwrap();
        assert_eq!(
            (first.assigned, first.enrolled, first.max_machines),
            (4, 3, 12)
        );
        assert_eq!(first.next_after.as_deref(), Some("b"));
        let public = serde_json::to_value(first).unwrap();
        assert_eq!(
            public["machines"][0],
            json!({
                "machine_id":"a","enrolled_at":null,"policy_revision":null,"policy_expires_at":null,
                "last_fetch_at":null,"last_fetched_license_revision":null,"last_fetched_policy_revision":null,"state":"unenrolled",
            })
        );
        assert_eq!(
            public["machines"][1],
            json!({
                "machine_id":"b","enrolled_at":NOW,"policy_revision":null,"policy_expires_at":null,
                "last_fetch_at":NOW+1,"last_fetched_license_revision":1,"last_fetched_policy_revision":null,"state":"unavailable",
            })
        );
        let second = store.fleet_inventory(ORG, Some("b"), 2, NOW + 2).unwrap();
        assert_eq!(second.machines[0].state, FleetMachineState::Pending);
        assert_eq!(second.machines[0].last_fetch_at, None);
        assert_eq!(second.machines[1].state, FleetMachineState::Served);
        assert_eq!(second.machines[1].last_fetch_at, Some(NOW + 1));
        assert_eq!(second.machines[1].last_fetched_policy_revision, Some(12));
        let public = serde_json::to_value(second).unwrap();
        assert_eq!(public["next_after"], Value::Null);
        assert_eq!(public["machines"][1].as_object().unwrap().len(), 8);
        assert!(
            store
                .fleet_inventory(ORG, Some("last"), 2, NOW)
                .unwrap()
                .machines
                .is_empty()
        );

        let stale = store
            .fleet_inventory(ORG, Some("c"), 1, NOW + 20)
            .unwrap()
            .machines
            .remove(0);
        assert_eq!(stale.state, FleetMachineState::Unavailable);
        assert_eq!(stale.policy_revision, None);
        assert_eq!(stale.policy_expires_at, None);
        assert_eq!(stale.last_fetched_policy_revision, Some(12));
        license(&store, &signer, 2, &["a", "b", "c", "d"], false);
        let mismatched = store
            .fleet_inventory(ORG, Some("c"), 1, NOW + 2)
            .unwrap()
            .machines
            .remove(0);
        assert_eq!(mismatched.state, FleetMachineState::Unavailable);
        policy(&store, &signer, "d", 2, 13, NOW + 30);
        let renewed = store
            .fleet_inventory(ORG, Some("c"), 1, NOW + 2)
            .unwrap()
            .machines
            .remove(0);
        assert_eq!(renewed.state, FleetMachineState::Pending);
        assert_eq!(renewed.last_fetched_license_revision, Some(1));
    }

    #[test]
    fn retired_identity_cascades_and_inactive_or_invalid_inventory_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let signer = SigningKey::from_bytes(&[65; 32]);
        let store = open(&temp.path().join("fleet.db"), &signer);
        license(&store, &signer, 1, &["retire"], false);
        enroll(&store, "retire", &signer);
        let proof = MachineProof::sign(ORG, "retire", &signer, NOW).unwrap();
        store
            .fetch_machine_policy(ORG, "retire", &proof, NOW)
            .unwrap();
        license(&store, &signer, 2, &[], false);
        assert_eq!(
            store.fleet_inventory(ORG, None, 1, NOW).unwrap().assigned,
            0
        );
        assert_eq!(
            store
                .conn()
                .unwrap()
                .query_row("SELECT count(*) FROM machine_policy_fetches", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        license(&store, &signer, 3, &["retire"], false);
        let reassigned = store
            .fleet_inventory(ORG, None, 1, NOW)
            .unwrap()
            .machines
            .remove(0);
        assert_eq!(reassigned.state, FleetMachineState::Unenrolled);
        assert_eq!(reassigned.last_fetch_at, None);
        for (after, limit) in [
            (None, 0),
            (None, 101),
            (Some("bad/slash"), 1),
            (Some(""), 1),
        ] {
            assert!(matches!(
                store.fleet_inventory(ORG, after, limit, NOW),
                Err(StoreError::InvalidPaging)
            ));
        }
        for (org, now) in [("missing", NOW), (ORG, NOW - 1), (ORG, NOW + 100)] {
            assert!(matches!(
                store.fleet_inventory(org, None, 1, now),
                Err(StoreError::EnterpriseInactive)
            ));
        }
        license(&store, &signer, 4, &[], true);
        assert!(matches!(
            store.fleet_inventory(ORG, None, 1, NOW),
            Err(StoreError::EnterpriseInactive)
        ));
    }
}
