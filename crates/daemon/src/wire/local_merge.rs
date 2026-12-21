//! A merge into the base writes another worktree, which needs its own grant.
use super::{Host, directory, session_frame};
use crate::{access::Principal, checkout_scope::Scope, password};
use anyhow::{Context, Result, ensure};
use pilsner_storage::{CheckoutClaim, CheckoutEdit};
use pilsner_workspaces::{merge, merge_to_base};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const TO: &str = "checkout_merge_request";
pub(super) const FROM: &str = "checkout_merge_from_base_request";

fn frame(m: &Value, code: Option<&str>, message: &str) -> Value {
    let kind = if m["type"] == TO {
        "checkout_merge_response"
    } else {
        "checkout_merge_from_base_response"
    };
    session_frame(
        kind,
        json!({"cwd":m["cwd"].as_str().unwrap_or_default(),"requestId":m["requestId"],"success":code.is_none(),
        "error":code.map(|code|json!({"code":code,"message":message}))}),
    )
}

fn outcome(m: &Value, code: Option<&str>) -> Value {
    let message = match code {
        Some("MERGE_CONFLICT") => "Resolve the conflicts in the target checkout before continuing",
        Some("NOT_ALLOWED") => "Merge is unavailable for this checkout",
        _ => "Could not merge; check the base branch, worktree status and pending Git operations",
    };
    frame(m, code, message)
}

fn unknown(m: &Value) -> Value {
    frame(
        m,
        Some("UNKNOWN"),
        "Merge outcome unknown; inspect Git status and history before retrying",
    )
}

pub(super) fn busy(m: &Value) -> Value {
    frame(m, Some("UNKNOWN"), "Checkout edits are busy")
}

struct Operation {
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    request: Value,
}

pub(super) async fn reply(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    request: Value,
) -> Value {
    let op = Operation {
        host,
        actor,
        lease,
        request: request.clone(),
    };
    match tokio::spawn(op.run()).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(_)) => outcome(&request, Some("NOT_ALLOWED")),
        Err(_) => unknown(&request),
    }
}

impl Operation {
    fn input(&self, scope: &Scope) -> Value {
        let m = &self.request;
        json!({"type":m["type"],"requestId":m["requestId"],"cwd":scope.root,"workspaceId":scope.id,
            "baseRef":m["baseRef"],"strategy":m["strategy"],"requireCleanTarget":m["requireCleanTarget"]})
    }

    fn authorize(&self, scope: &Scope) -> Result<()> {
        ensure!(!*self.host.stop.borrow(), "Stopping");
        if let Some(lease) = &self.lease {
            ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
        }
        let policy = self.host.policy.as_ref();
        self.actor.check(policy, "connect", &Value::Null)?;
        self.actor.check(
            policy,
            self.request["type"].as_str().context("Missing method")?,
            &self.input(scope),
        )
    }

    async fn check(&self, scope: &Scope) -> Result<()> {
        let cwd = scope.root.to_str().context("Invalid checkout")?.to_owned();
        let current = Scope::resolve(&self.host, cwd, Some(scope.id.clone())).await?;
        ensure!(
            current == *scope && tokio::fs::canonicalize(&scope.root).await? == scope.root,
            "Checkout changed"
        );
        self.authorize(scope)
    }

    async fn notify(&self, scope: &Scope) {
        let input = self.input(scope);
        let can_read = || {
            self.actor
                .check(self.host.policy.as_ref(), "checkout_status_request", &input)
                .is_ok()
        };
        if can_read()
            && let Ok(status) = directory::checkout(&self.host, &input).await
            && can_read()
        {
            let _ = self
                .host
                .events
                .send(json!({"checkoutChanged":status,"checkoutWorkspace":scope.id}));
        }
    }

    async fn run(self) -> Result<Value> {
        let m = &self.request;
        let Ok(edit) = self.host.files.try_edit() else {
            return Ok(busy(m));
        };
        let key = m["requestId"]
            .as_str()
            .context("Missing request ID")?
            .to_owned();
        let cwd = m["cwd"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .context("Missing checkout")?;
        let source = Scope::resolve(&self.host, cwd.to_owned(), None).await?;
        self.check(&source).await?;
        let requested = m
            .get("baseRef")
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 1024)
                    .context("Invalid base")
            })
            .transpose()?;
        let clean = m
            .get("requireCleanTarget")
            .map(|v| v.as_bool().context("Invalid clean option"))
            .transpose()?
            .unwrap_or(true);
        let squash = match m.get("strategy") {
            None => false,
            Some(v) if m["type"] == TO && v == "merge" => false,
            Some(v) if m["type"] == TO && v == "squash" => true,
            _ => anyhow::bail!("Invalid merge strategy"),
        };
        let prepared = if m["type"] == TO {
            let p = merge_to_base::prepare(&source.root, source.base.as_deref(), requested).await?;
            let target = Scope::resolve(
                &self.host,
                p.target().to_str().context("Invalid target")?.to_owned(),
                None,
            )
            .await?;
            self.check(&target).await?;
            Some((p, target))
        } else {
            None
        };
        let target = prepared.as_ref().map(|(_, t)| t);
        let intent = json!({"source":self.input(&source),"target":target.map(|t|self.input(t))});
        let claim_key = key.clone();
        let claim = self
            .host
            .db
            .call(move |db| db.reserve_checkout_edit(CheckoutEdit::Merge, &claim_key, &intent))
            .await?;
        self.check(&source).await?;
        if let Some(t) = target {
            self.check(t).await?;
        }
        match claim {
            CheckoutClaim::Completed(code) => return Ok(outcome(m, code.as_deref())),
            CheckoutClaim::Uncertain => return Ok(unknown(m)),
            CheckoutClaim::Execute => {}
        }
        let result = if let Some((p, t)) = &prepared {
            merge_to_base::execute(p, &source.blocked, &t.blocked, squash, clean)
                .await
                .map(|r| r == merge_to_base::MergeResult::Conflict)
        } else {
            merge::from_base(
                &source.root,
                &source.blocked,
                source.base.as_deref(),
                requested,
                clean,
            )
            .await
            .map(|r| r == merge::MergeResult::Conflict)
        };
        let code = match result {
            Ok(false) => None,
            Ok(true) => Some("MERGE_CONFLICT"),
            Err(_) => Some("UNKNOWN"),
        };
        if self
            .host
            .db
            .call(move |db| db.finish_checkout_edit(CheckoutEdit::Merge, &key, code))
            .await
            .is_err()
        {
            return Ok(unknown(m));
        }
        drop(edit);
        self.check(&source).await?;
        if let Some(t) = target {
            self.check(t).await?;
            self.notify(t).await;
        }
        self.notify(&source).await;
        Ok(outcome(m, code))
    }
}
