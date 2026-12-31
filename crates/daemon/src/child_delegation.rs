//! Owner grants for local cross-workspace child creation only.
use super::*;
use crate::access::{Origin, Principal};
use pilsner_storage::{Agent, Workspace};
use sha2::{Digest, Sha256};
use std::sync::RwLock;
use subtle::ConstantTimeEq;

pub(crate) const TOKEN_ENV: &str = "PILSNER_CHILD_DELEGATION_TOKEN";

#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Scope {
    pub parent_agent_id: String,
    pub source_workspace_id: String,
    pub target_workspace_id: String,
}

pub(crate) fn validate(values: &[Scope]) -> Result<()> {
    let mut unique = std::collections::HashSet::new();
    ensure!(values.len() <= 256, "too many child delegation grants");
    for scope in values {
        ensure!(
            scope.source_workspace_id != scope.target_workspace_id
                && [
                    &scope.parent_agent_id,
                    &scope.source_workspace_id,
                    &scope.target_workspace_id
                ]
                .into_iter()
                .all(|id| !id.is_empty()
                    && id.len() <= 256
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)))
                && unique.insert(scope),
            "invalid or duplicate child delegation grant"
        );
    }
    Ok(())
}

#[derive(Clone, Default)]
pub(super) struct Grants(Arc<RwLock<HashMap<Scope, Arc<()>>>>);

#[derive(Clone)]
pub(super) struct Grant {
    pub scope: Scope,
    epoch: Arc<()>,
}

impl Grants {
    pub fn update(&self, config: &config::Config) {
        let mut current = self.0.write().unwrap();
        current.retain(|scope, _| permitted(config, scope));
        for scope in &config.child_delegations {
            if permitted(config, scope) {
                current.entry(scope.clone()).or_default();
            }
        }
    }

    pub fn targets(&self, agent: &Agent) -> Vec<Grant> {
        self.0
            .read()
            .unwrap()
            .iter()
            .filter(|(scope, _)| {
                scope.parent_agent_id == agent.id && scope.source_workspace_id == agent.workspace_id
            })
            .map(|(scope, epoch)| Grant {
                scope: scope.clone(),
                epoch: epoch.clone(),
            })
            .collect()
    }

    pub fn with_grant<T>(&self, grant: &Grant, action: impl FnOnce() -> Result<T>) -> Result<T> {
        let scopes = self.0.read().unwrap();
        ensure!(
            scopes
                .get(&grant.scope)
                .is_some_and(|epoch| Arc::ptr_eq(epoch, &grant.epoch)),
            "child delegation is no longer authorized"
        );
        action()
    }
}

fn permitted(config: &config::Config, scope: &Scope) -> bool {
    config.child_delegations.contains(scope)
        && [&scope.source_workspace_id, &scope.target_workspace_id]
            .into_iter()
            .all(|id| config.trusted_workspaces.contains(id))
}

impl Scope {
    pub fn check_policy(&self, actor: &Principal, policy: &dyn access::AccessPolicy) -> Result<()> {
        actor.check(
            policy,
            "mcp.agent.delegate",
            &json!({
                "agentId":self.parent_agent_id, "workspaceId":self.target_workspace_id,
                "sourceWorkspaceId":self.source_workspace_id,
            }),
        )
    }

    pub fn check_child(&self, db: &Store, child: &str) -> Result<()> {
        self.check(db)?;
        let child = db.agent(child)?;
        ensure!(
            !child.archived
                && child.status != "closed"
                && child.workspace_id == self.target_workspace_id
                && child.parent_id.as_deref() == Some(&self.parent_agent_id),
            "delegated child is unavailable"
        );
        Ok(())
    }

    pub fn check(&self, db: &Store) -> Result<()> {
        let parent = db.agent(&self.parent_agent_id)?;
        ensure!(
            !parent.archived
                && parent.status != "closed"
                && parent.workspace_id == self.source_workspace_id,
            "delegation caller is unavailable"
        );
        for id in [&self.source_workspace_id, &self.target_workspace_id] {
            ensure!(
                !db.workspace(id)?.archived,
                "delegation workspace is archived"
            );
        }
        Ok(())
    }
}

struct Launch {
    digest: [u8; 32],
    scopes: Vec<Grant>,
    parent_review_workspace: Option<String>,
    valid: bool,
}

#[derive(Clone, Default)]
pub(super) struct Launches(Arc<std::sync::Mutex<HashMap<String, Launch>>>);

pub(super) struct ActiveLaunch {
    launches: Launches,
    agent: String,
    digest: [u8; 32],
}

impl Drop for ActiveLaunch {
    fn drop(&mut self) {
        let mut launches = self.launches.0.lock().unwrap();
        if launches
            .get(&self.agent)
            .is_some_and(|l| l.digest == self.digest)
        {
            launches.remove(&self.agent);
        }
    }
}

impl Launches {
    pub fn invalidate(&self) {
        for launch in self.0.lock().unwrap().values_mut() {
            launch.valid = false;
        }
    }

    pub fn active(&self, agent: &str) -> bool {
        self.0.lock().unwrap().contains_key(agent)
    }

    pub fn issue(
        &self,
        a: &Agent,
        scopes: Vec<Grant>,
        parent_review: bool,
    ) -> (zeroize::Zeroizing<String>, ActiveLaunch) {
        let value = zeroize::Zeroizing::new(format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ));
        let digest = Sha256::digest(value.as_bytes()).into();
        self.0.lock().unwrap().insert(
            a.id.clone(),
            Launch {
                digest,
                scopes,
                parent_review_workspace: parent_review.then(|| a.workspace_id.clone()),
                valid: true,
            },
        );
        (
            value,
            ActiveLaunch {
                launches: self.clone(),
                agent: a.id.clone(),
                digest,
            },
        )
    }

    pub fn with_parent_review<T>(
        &self,
        agent: &str,
        workspace: &str,
        token: Option<&str>,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let token = token
            .filter(|value| value.len() == 64)
            .context("active launch proof required")?;
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let launches = self.0.lock().unwrap();
        ensure!(
            launches.get(agent).is_some_and(|launch| launch.valid
                && launch.parent_review_workspace.as_deref() == Some(workspace)
                && bool::from(launch.digest.ct_eq(&digest))),
            "active launch proof required"
        );
        action()
    }

    pub fn authorize(&self, scope: &Scope, token: Option<&str>) -> Result<(Grant, LaunchProof)> {
        let token = token
            .filter(|value| value.len() == 64)
            .context("active launch proof required")?;
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let proof = LaunchProof { digest };
        let launches = self.0.lock().unwrap();
        let grant = launches
            .get(&scope.parent_agent_id)
            .filter(|launch| launch.valid && bool::from(launch.digest.ct_eq(&digest)))
            .and_then(|launch| launch.scopes.iter().find(|grant| &grant.scope == scope))
            .cloned()
            .context("active launch proof required")?;
        Ok((grant, proof))
    }

    pub fn with_proof<T>(
        &self,
        grant: &Grant,
        proof: &LaunchProof,
        action: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let launches = self.0.lock().unwrap();
        ensure!(
            launches.get(&grant.scope.parent_agent_id).is_some_and(
                |launch| launch.valid && bool::from(launch.digest.ct_eq(&proof.digest))
            ),
            "active launch proof required"
        );
        action()
    }
}

pub(super) struct LaunchProof {
    digest: [u8; 32],
}

impl Host {
    pub(super) fn delegation_local(&self, actor: &Principal) -> bool {
        !self.remote_listener && actor.origin == Origin::Local && actor.session.is_none()
    }

    pub(super) fn delegation_grant(
        &self,
        actor: &Principal,
        parent: &Agent,
        target: &Workspace,
        token: Option<&str>,
    ) -> Result<(Grant, LaunchProof)> {
        ensure!(
            self.delegation_local(actor),
            "local direct launch required for cross-workspace delegation"
        );
        let scope = Scope {
            parent_agent_id: parent.id.clone(),
            source_workspace_id: parent.workspace_id.clone(),
            target_workspace_id: target.id.clone(),
        };
        let (grant, proof) = self.child_launches.authorize(&scope, token)?;
        self.child_delegations
            .with_grant(&grant, || scope.check_policy(actor, self.policy.as_ref()))?;
        Ok((grant, proof))
    }
}
