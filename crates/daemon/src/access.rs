//! Installation-wide access checks. The public workspace builds without licensed components.
use anyhow::Result;
use futures_util::future::BoxFuture;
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

/// A remote approval is never represented by a client-supplied flag. Its
/// one-shot closure rechecks the signed policy at commit time.
pub type SwarmRecheck = Box<dyn FnOnce(&Value) -> Result<()> + Send>;
pub type SwarmRedemption = BoxFuture<'static, Result<SwarmRecheck>>;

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
    /// Stable internal key for records owned by the current managed local identity.
    fn managed_owner_key(&self) -> Result<Option<String>> {
        Ok(None)
    }
    /// Inspect a host-constructed Swarm change without granting it. An error
    /// hides the action; Some is the resource requiring a one-use approval.
    fn swarm_approval_scope(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        target: &Value,
    ) -> Result<Option<String>> {
        self.authorize(origin, session, method, target)?;
        Ok(None)
    }
    /// Called after local preconditions pass. Returning a future releases
    /// the workspace writer before the network exchange starts.
    fn admit_swarm_change(
        self: Arc<Self>,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        target: &Value,
    ) -> Result<Option<SwarmRedemption>> {
        self.authorize(origin, session, method, target)?;
        Ok(None)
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
    pub(crate) fn can_review_provider_requests(&self) -> bool {
        matches!(
            self.origin,
            Origin::Local | Origin::ManagedLocal | Origin::Organization
        )
    }

    pub fn check(&self, policy: &dyn AccessPolicy, method: &str, input: &Value) -> Result<()> {
        policy.authorize(self.origin, self.session.as_deref(), method, input)
    }
}

/// Keep transient identity out of SQLite. Recovery holds unclaimed prompts until
/// an authenticated caller explicitly promotes one under fresh authority.
pub(super) struct DispatchAuthority {
    pub principal: Principal,
    pub delegation: Option<(super::child_delegation::Grant, String)>,
    pub swarm: Option<super::wire::swarm_agent::QueueGrant>,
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
        self.insert(
            agent,
            message,
            DispatchAuthority {
                principal,
                delegation,
                swarm: None,
            },
        );
    }
    pub(crate) fn assign_swarm(
        &self,
        agent: &str,
        message: &str,
        principal: Principal,
        swarm: super::wire::swarm_agent::QueueGrant,
    ) {
        self.insert(
            agent,
            message,
            DispatchAuthority {
                principal,
                delegation: None,
                swarm: Some(swarm),
            },
        );
    }
    fn insert(&self, agent: &str, message: &str, authority: DispatchAuthority) {
        self.0
            .lock()
            .unwrap()
            .entry(agent.to_owned())
            .or_default()
            .insert(message.to_owned(), authority);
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
