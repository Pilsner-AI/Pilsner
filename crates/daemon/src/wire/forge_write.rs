//! Host-owned, replayable remote operations on a registered checkout.
use super::{Host, directory, forge, session_frame};
use crate::{access::Principal, checkout_scope::Scope, password};
use anyhow::{Context, Result, ensure};
use pilsner_forge::{CreateOutcomeUnknown, ForgeBridge, MergeOutcomeUnknown};
use pilsner_storage::{ForgeClaim, ForgeOutcome};
use pilsner_workspaces::remote_sync::{self, Direction};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const PUSH: &str = "checkout_push_request";
pub(super) const PULL: &str = "checkout_pull_request";
pub(super) const CREATE: &str = "checkout_pr_create_request";
pub(super) const MERGE: &str = "checkout_pr_merge_request";
pub(super) const AUTO: &str = "checkout.forge.set_auto_merge.request";
pub(super) const LEGACY_AUTO: &str = "checkout.github.set_auto_merge.request";

fn response(m: &Value, result: ForgeOutcome) -> Value {
    let transfer = matches!(m["type"].as_str(), Some(PUSH | PULL));
    let error = match &result {
        ForgeOutcome::Applied | ForgeOutcome::Created { .. } => None,
        ForgeOutcome::Denied if transfer => {
            Some(("NOT_ALLOWED", "Remote Git is unavailable for this checkout"))
        }
        ForgeOutcome::Failed if transfer => Some((
            "UNKNOWN",
            "Git transfer failed; check the branch, origin and local changes",
        )),
        ForgeOutcome::Uncertain if transfer => Some((
            "UNKNOWN",
            "Transfer outcome unknown; inspect the local and remote branch before retrying",
        )),
        ForgeOutcome::Denied => Some((
            "NOT_ALLOWED",
            "Pull request operation not authorized for this checkout",
        )),
        ForgeOutcome::Failed => Some((
            "UNKNOWN",
            "Could not apply the requested pull request change",
        )),
        ForgeOutcome::Uncertain => Some((
            "UNKNOWN",
            "Outcome unknown; inspect the pull request before issuing a new request",
        )),
    };
    let mut payload = json!({"requestId":m["requestId"],"cwd":m["cwd"].as_str().unwrap_or_default(),
        "error":error.map(|(code,message)|json!({"code":code,"message":message}))});
    if m["type"] == CREATE {
        let created = match result {
            ForgeOutcome::Created { number, url } => Some((number, url)),
            _ => None,
        };
        let (number, url) = created.unzip();
        payload["number"] = json!(number);
        payload["url"] = json!(url);
    } else {
        payload["success"] = json!(error.is_none());
        if matches!(m["type"].as_str(), Some(AUTO | LEGACY_AUTO)) {
            payload["enabled"] = json!(m["enabled"] == true);
        }
    }
    let kind = m["type"]
        .as_str()
        .expect("recognized method")
        .replace("request", "response");
    session_frame(&kind, payload)
}

pub(super) fn busy(m: &Value) -> Value {
    let mut reply = response(m, ForgeOutcome::Failed);
    reply["message"]["payload"]["error"]["message"] = json!("Pull request operations are busy");
    reply
}

pub(super) async fn reply(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    request: Value,
) -> Value {
    let fallback = request.clone();
    // Once admitted, the host owns the outcome even if the client disconnects.
    match tokio::spawn(async move {
        let result = run(&host, &actor, lease.as_ref(), &request)
            .await
            .unwrap_or(ForgeOutcome::Denied);
        response(&request, result)
    })
    .await
    {
        Ok(reply) => reply,
        Err(_) => response(&fallback, ForgeOutcome::Uncertain),
    }
}

struct Write<'a> {
    host: &'a Host,
    actor: &'a Principal,
    lease: Option<&'a password::Lease>,
    scope: Scope,
    request: &'a Value,
    key: &'a str,
    bridge: ForgeBridge,
    access: Value,
}

impl Write<'_> {
    async fn check(&self) -> Result<()> {
        let cwd = self.request["cwd"].as_str().context("Missing checkout")?;
        let current =
            Scope::resolve(self.host, cwd.to_owned(), Some(self.scope.id.clone())).await?;
        ensure!(
            current == self.scope && tokio::fs::canonicalize(&current.root).await? == current.root,
            "Checkout changed"
        );
        let config = self.host.config.read().await;
        ensure!(
            config.forge.watch_enabled()
                && (self.request["type"] == PULL || config.forge.writes_enabled())
                && self.bridge.same_configuration(&config.forge)
                && config.trusted_workspaces.contains(&self.scope.id),
            "Untrusted checkout"
        );
        forge::authorize(self.host, self.actor, self.lease, &self.access)?;
        self.actor.check(
            self.host.policy.as_ref(),
            if self.request["type"] == PULL {
                "git.fetch"
            } else {
                "forge.edit"
            },
            &self.access,
        )
    }

    async fn bind(&mut self, identity: Value) -> Result<()> {
        self.access["target"] = identity.clone();
        let key = self.key.to_owned();
        self.host
            .db
            .call(move |db| db.bind_forge_target(&key, &identity))
            .await?;
        self.check().await
    }

    async fn transfer(&mut self, direction: Direction) -> Result<ForgeOutcome> {
        let Ok(edit) = self.host.files.try_edit() else {
            return Ok(ForgeOutcome::Failed);
        };
        let (remote, url, repository) =
            self.bridge.branch_transfer_remote(&self.scope.root).await?;
        let Ok(prepared) = remote_sync::prepare_remote_with_git(
            &self.scope.root,
            &self.scope.blocked,
            &remote,
            &url,
            repository.host(),
            repository.project_path(),
            self.bridge.git_executable(),
            direction,
        )
        .await
        else {
            return Ok(ForgeOutcome::Failed);
        };
        self.bind(prepared.identity()).await?;
        if remote_sync::recheck(&prepared).await.is_err() {
            return Ok(ForgeOutcome::Failed);
        }
        self.check().await?;
        let outcome = match remote_sync::execute(&prepared).await {
            Ok(()) => ForgeOutcome::Applied,
            Err(e) if e.is::<remote_sync::TransferOutcomeUnknown>() => ForgeOutcome::Uncertain,
            Err(_) => ForgeOutcome::Failed,
        };
        drop(edit);
        Ok(outcome)
    }

    async fn execute(&mut self) -> Result<ForgeOutcome> {
        self.check().await?;
        if self.request["type"] == PUSH {
            return self.transfer(Direction::Push).await;
        }
        if self.request["type"] == PULL {
            return self.transfer(Direction::Pull).await;
        }
        if self.request["type"] == CREATE {
            let Ok(prepared) = self
                .bridge
                .prepare_create(&self.scope.root, self.request, self.scope.base.as_deref())
                .await
            else {
                return Ok(ForgeOutcome::Failed);
            };
            self.bind(prepared.identity()).await?;
            if self
                .bridge
                .recheck_create(&self.scope.root, &prepared)
                .await
                .is_err()
            {
                return Ok(ForgeOutcome::Failed);
            }
            self.check().await?;
            return Ok(
                match self
                    .bridge
                    .execute_create(&self.scope.root, &prepared)
                    .await
                {
                    Ok(pr) => ForgeOutcome::Created {
                        number: pr.number,
                        url: pr.url,
                    },
                    Err(e) if e.is::<CreateOutcomeUnknown>() => ForgeOutcome::Uncertain,
                    Err(_) => ForgeOutcome::Failed,
                },
            );
        }
        let Ok(prepared) = self
            .bridge
            .prepare_merge(&self.scope.root, self.request)
            .await
        else {
            return Ok(ForgeOutcome::Failed);
        };
        self.bind(prepared.identity()).await?;
        if self
            .bridge
            .recheck_merge(&self.scope.root, &prepared)
            .await
            .is_err()
        {
            return Ok(ForgeOutcome::Failed);
        }
        self.check().await?;
        Ok(
            match self.bridge.execute_merge(&self.scope.root, &prepared).await {
                Ok(()) => ForgeOutcome::Applied,
                Err(e) if e.is::<MergeOutcomeUnknown>() => ForgeOutcome::Uncertain,
                Err(_) => ForgeOutcome::Failed,
            },
        )
    }
}

async fn run(
    host: &Host,
    actor: &Principal,
    lease: Option<&password::Lease>,
    request: &Value,
) -> Result<ForgeOutcome> {
    let _permit = host.forge_reads.try_acquire()?;
    if matches!(request["type"].as_str(), Some(PUSH | PULL)) {
        ensure!(
            request.as_object().is_some_and(|map| map
                .keys()
                .all(|k| matches!(k.as_str(), "type" | "requestId" | "cwd"))),
            "Unexpected transfer fields"
        );
    }
    let key = request["requestId"]
        .as_str()
        .context("Missing request ID")?;
    let cwd = request["cwd"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .context("Missing checkout")?;
    let scope = Scope::resolve(host, cwd.to_owned(), None).await?;
    pilsner_workspace_bridge::history::require_checkout_root(&scope.root).await?;
    let access = json!({"type":request["type"],"cwd":cwd,"workspaceId":scope.id,"requestId":key,
        "mergeMethod":request["mergeMethod"],"enabled":request["enabled"]});
    let intent = json!({"workspace":scope.id,"request":request});
    let mut op = Write {
        host,
        actor,
        lease,
        scope,
        request,
        key,
        access,
        bridge: host.config.read().await.forge.clone(),
    };
    op.check().await?;
    let claim_key = key.to_owned();
    match host
        .db
        .call(move |db| db.reserve_forge(&claim_key, &intent))
        .await?
    {
        ForgeClaim::Replay { target, outcome } => {
            op.access["target"] = json!(target);
            op.check().await?;
            Ok(outcome)
        }
        ForgeClaim::Execute => {
            let outcome = op.execute().await.unwrap_or(ForgeOutcome::Denied);
            if outcome != ForgeOutcome::Uncertain {
                let stored = outcome.clone();
                let key = key.to_owned();
                if host
                    .db
                    .call(move |db| db.finish_forge(&key, &stored))
                    .await
                    .is_err()
                {
                    return Ok(ForgeOutcome::Uncertain);
                }
            }
            if outcome != ForgeOutcome::Denied {
                op.check().await?;
            }
            if outcome == ForgeOutcome::Applied
                && matches!(request["type"].as_str(), Some(PUSH | PULL))
                && actor
                    .check(host.policy.as_ref(), "checkout_status_request", &op.access)
                    .is_ok()
                && let Ok(status) = directory::checkout(host, &op.access).await
                && op.check().await.is_ok()
            {
                let _ = host
                    .events
                    .send(json!({"checkoutChanged":status,"checkoutWorkspace":op.scope.id}));
            }
            Ok(outcome)
        }
    }
}
