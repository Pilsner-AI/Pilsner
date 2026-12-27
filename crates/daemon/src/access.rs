//! Installation-wide access checks. The Community binary has no paid dependencies.
use anyhow::Result;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Local,
    ManagedLocal,
    RecoveryLocal,
    Password,
    Device,
    Organization,
}

/// Host-side policy adapters must resolve identity and trusted resource bindings
/// independently; caller-supplied fields are requests, never proof of authority.
pub trait AccessPolicy: Send + Sync {
    /// Only policies which can reauthorize the local owner without a session opt in.
    fn startup_recovery(&self) -> bool {
        false
    }

    /// A session authenticated during a managed term cannot change authority in place.
    fn bind(&self, origin: Origin) -> Result<Origin> {
        Ok(origin)
    }
    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()>;
}

#[derive(Clone)]
pub(crate) struct Principal {
    pub origin: Origin,
    pub session: Option<Arc<str>>,
}
impl Principal {
    pub fn check(&self, policy: &dyn AccessPolicy, method: &str, input: &Value) -> Result<()> {
        policy.authorize(self.origin, self.session.as_deref(), method, input)
    }
}

/// Keep transient identity out of SQLite. Recovery holds unclaimed prompts until
/// an authenticated caller explicitly promotes one under fresh authority.
pub(super) struct DispatchAuthority {
    pub principal: Principal,
    pub delegation: Option<(super::child_delegation::Grant, String)>,
}
type ByAgent = HashMap<String, HashMap<String, DispatchAuthority>>;
#[derive(Clone, Default)]
pub(crate) struct DispatchGrants(Arc<Mutex<ByAgent>>);
impl DispatchGrants {
    pub fn assign(&self, agent: &str, message: &str, principal: Principal) {
        self.assign_scoped(agent, message, principal, None);
    }
    pub fn assign_scoped(
        &self,
        agent: &str,
        message: &str,
        principal: Principal,
        delegation: Option<(super::child_delegation::Grant, String)>,
    ) {
        self.0
            .lock()
            .unwrap()
            .entry(agent.to_owned())
            .or_default()
            .insert(
                message.to_owned(),
                DispatchAuthority {
                    principal,
                    delegation,
                },
            );
    }
    pub fn take(&self, agent: &str, message: &str) -> Option<DispatchAuthority> {
        let mut all = self.0.lock().unwrap();
        let pending = all.get_mut(agent)?;
        let actor = pending.remove(message);
        if pending.is_empty() {
            all.remove(agent);
        }
        actor
    }
    pub fn clear(&self, agent: &str) {
        self.0.lock().unwrap().remove(agent);
    }
}

pub struct Community;
impl AccessPolicy for Community {
    fn startup_recovery(&self) -> bool {
        true
    }

    fn authorize(&self, origin: Origin, _: Option<&str>, _: &str, _: &Value) -> Result<()> {
        anyhow::ensure!(
            origin != Origin::Organization,
            "organization sign-in unavailable"
        );
        Ok(())
    }
}
