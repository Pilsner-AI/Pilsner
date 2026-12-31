//! One handshake per grant. No renderer ever needs the host's reusable runtime credential.
use crate::access::{AccessPolicy, Origin};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

const LIFETIME: Duration = Duration::from_secs(15);
const CAPACITY: usize = 32;

pub(super) fn managed_binding(policy: &dyn AccessPolicy, admitted: Origin) -> bool {
    admitted == Origin::ManagedLocal
        && policy
            .bind(Origin::Local)
            .is_ok_and(|current| current == admitted)
}

#[derive(Default)]
pub(super) struct Tickets(Mutex<HashMap<[u8; 32], (Instant, Origin)>>);

impl Tickets {
    pub(super) fn issue(&self, origin: Origin, now: Instant) -> Option<String> {
        let mut active = self.0.lock().ok()?;
        active.retain(|_, (expires, _)| *expires > now);
        if active.len() >= CAPACITY {
            return None;
        }
        let ticket = format!(
            "pdt1_{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        );
        active.insert(
            Sha256::digest(ticket.as_bytes()).into(),
            (now + LIFETIME, origin),
        );
        Some(ticket)
    }

    pub(super) fn consume(&self, ticket: &str, now: Instant) -> Option<Origin> {
        if ticket.len() != 69 || !ticket.starts_with("pdt1_") {
            return None;
        }
        let key: [u8; 32] = Sha256::digest(ticket.as_bytes()).into();
        let (expires, authority) = self.0.lock().ok()?.remove(&key)?;
        (expires > now).then_some(authority)
    }
}

pub(super) fn matches_admission(grant: Option<Origin>, current: Origin) -> bool {
    grant.is_none_or(|issued_as| issued_as == current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn managed_grants_refuse_owner_recovery_and_entitlement_switches() {
        struct Policy(AtomicBool);
        impl AccessPolicy for Policy {
            fn bind(&self, _: Origin) -> anyhow::Result<Origin> {
                Ok(if self.0.load(Ordering::SeqCst) {
                    Origin::ManagedLocal
                } else {
                    Origin::RecoveryLocal
                })
            }
            fn authorize(
                &self,
                _: Origin,
                _: Option<&str>,
                _: &str,
                _: &serde_json::Value,
            ) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let policy = Policy(AtomicBool::new(true));
        let tickets = Tickets::default();
        let now = Instant::now();
        assert!(!managed_binding(&policy, Origin::Local));
        assert!(!managed_binding(&policy, Origin::RecoveryLocal));
        assert!(managed_binding(&policy, Origin::ManagedLocal));
        let ticket = tickets.issue(Origin::ManagedLocal, now).unwrap();
        policy.0.store(false, Ordering::SeqCst);
        assert!(!managed_binding(&policy, Origin::ManagedLocal));
        assert!(!matches_admission(
            tickets.consume(&ticket, now),
            policy.bind(Origin::Local).unwrap()
        ));
    }

    #[test]
    fn grants_expire_at_the_deadline_and_are_spent_once() {
        let tickets = Tickets::default();
        let now = Instant::now();
        let first = tickets.issue(Origin::ManagedLocal, now).unwrap();
        assert_eq!(tickets.consume(&first, now), Some(Origin::ManagedLocal));
        assert_eq!(tickets.consume(&first, now), None);
        let last = (0..CAPACITY)
            .map(|_| tickets.issue(Origin::Local, now).unwrap())
            .last()
            .unwrap();
        assert!(tickets.issue(Origin::Local, now).is_none());
        assert_eq!(tickets.consume(&last, now + LIFETIME), None);
        assert!(tickets.issue(Origin::Local, now + LIFETIME).is_some());
        assert_eq!(tickets.0.lock().unwrap().len(), 1);
    }
}
