//! Resolve checkout identity before policy and keep admitted Git edits alive on disconnect.
use super::{Host, directory, forge, managed, session_frame};
use crate::{access::Principal, checkout_scope::Scope, password};
use anyhow::{Context, Result, ensure};
use pilsner_storage::{CheckoutClaim, CheckoutEdit};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const RENAME: &str = "checkout.rename_branch.request";
pub(super) const REFRESH: &str = "checkout.refresh.request";
pub(super) const BASE: &str = "workspace.base_branch.set.request";

fn response(m: &Value, result: Option<&str>, error: Option<&str>) -> Value {
    if m["type"] == BASE {
        return session_frame(
            "workspace.base_branch.set.response",
            json!({
                "requestId":m["requestId"],"workspaceId":m["workspaceId"],"baseRef":result,
                "accepted":error.is_none(),"error":error
            }),
        );
    }
    let mut payload = json!({"cwd":m["cwd"],"requestId":m["requestId"],"success":error.is_none(),
        "error":error.map(|message|json!({"code":"UNKNOWN","message":message}))});
    if m["type"] == RENAME {
        payload["currentBranch"] = json!(result);
        session_frame("checkout.rename_branch.response", payload)
    } else {
        session_frame("checkout.refresh.response", payload)
    }
}

pub(super) fn problem(m: &Value, reason: &str) -> Value {
    response(m, None, Some(reason))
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
        Ok(Ok(value)) => value,
        Ok(Err(_)) => problem(&request, "The checkout or requested branch is unavailable"),
        Err(_) => problem(
            &request,
            "Checkout outcome unknown; check Git status before retrying",
        ),
    }
}

impl Operation {
    fn authorize(&self, method: &str) -> Result<()> {
        ensure!(!*self.host.stop.borrow(), "Stopping");
        if let Some(lease) = &self.lease {
            ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
        }
        self.actor
            .check(self.host.policy.as_ref(), "connect", &Value::Null)?;
        self.actor
            .check(self.host.policy.as_ref(), method, &self.request)
    }

    async fn run(mut self) -> Result<Value> {
        let _permit = self.host.history_reads.try_acquire()?;
        let edit = if self.request["type"] == REFRESH {
            None
        } else {
            Some(self.host.files.try_edit()?)
        };
        let (result, changed) = if self.request["type"] == BASE {
            let id = self.request["workspaceId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 256)
                .context("Missing workspace")?
                .to_owned();
            let workspace = self.host.db.call(move |db| db.workspace(&id)).await?;
            ensure!(
                !workspace.archived && managed::is_managed(&self.host.home, &workspace),
                "Not a managed worktree"
            );
            self.request["cwd"] = json!(workspace.cwd);
            self.request["projectId"] = json!(workspace.project_id);
            self.authorize(BASE)?;
            let parent = self
                .host
                .home
                .join("worktrees")
                .join(managed::bucket(&workspace.project_id));
            let checked = pilsner_workspaces::creation::worktree_setup(&parent, &workspace.id)
                .await?
                .context("Unknown worktree")?;
            ensure!(
                checked.path == std::path::Path::new(&workspace.cwd),
                "Worktree moved"
            );
            let input = self.request["baseRef"].as_str().context("Missing base")?;
            let exact =
                pilsner_workspace_bridge::history::resolve_base(&checked.path, input).await?;
            self.request["baseRef"] = json!(exact);
            self.authorize(BASE)?;
            let saved = exact.clone();
            let ids = self
                .host
                .db
                .call(move |db| db.update_checkout_base(&workspace, &saved))
                .await?;
            (Some(exact), ids)
        } else {
            let cwd = self.request["cwd"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .context("Missing checkout")?
                .to_owned();
            let scope = Scope::resolve(&self.host, cwd, None).await?;
            ensure!(
                tokio::fs::canonicalize(&scope.root).await? == scope.root,
                "Checkout moved"
            );
            self.request["workspaceId"] = json!(scope.id);
            if self.request["type"] == RENAME {
                self.authorize(RENAME)?;
                self.rename(scope).await?
            } else {
                self.authorize(REFRESH)?;
                (None, Vec::new())
            }
        };
        drop(edit);
        for id in changed {
            let _ = self.host.events.send(json!({"workspaceChanged":id}));
        }
        // A read failure after a successful edit must not suggest that Git
        // should run the mutation a second time.
        let status = self.publish_status().await;
        if self.request["type"] == REFRESH {
            status?;
        }
        Ok(response(&self.request, result.as_deref(), None))
    }

    async fn publish_status(&self) -> Result<()> {
        self.authorize("checkout_status_request")?;
        let status = directory::checkout(&self.host, &self.request).await?;
        let mut event =
            json!({"checkoutChanged":status, "checkoutWorkspace":self.request["workspaceId"]});
        if self.request["type"] == REFRESH {
            forge::attach(&self.host, &self.actor, self.lease.as_ref(), &mut event).await;
            self.authorize(REFRESH)?;
        }
        self.authorize("checkout_status_request")?;
        let _ = self.host.events.send(event);
        Ok(())
    }

    async fn rename(&self, scope: Scope) -> Result<(Option<String>, Vec<String>)> {
        let key = self.request["requestId"]
            .as_str()
            .context("Missing request ID")?
            .to_owned();
        let name = self.request["branch"]
            .as_str()
            .context("Missing branch")?
            .to_owned();
        let intent = json!({"workspace":scope.id,"cwd":scope.root,"branch":name});
        let claim_key = key.clone();
        let claim = self
            .host
            .db
            .call(move |db| db.reserve_checkout_edit(CheckoutEdit::Rename, &claim_key, &intent))
            .await?;
        self.authorize(RENAME)?;
        match claim {
            CheckoutClaim::Completed(None) => return Ok((Some(name), vec![])),
            CheckoutClaim::Completed(Some(_)) => anyhow::bail!("Branch rename failed"),
            CheckoutClaim::Uncertain => anyhow::bail!("Inspect branch before retrying"),
            CheckoutClaim::Execute => {}
        }
        let cwd = scope.root.to_str().context("Invalid checkout")?.to_owned();
        let current = Scope::resolve(&self.host, cwd.clone(), Some(scope.id.clone())).await?;
        ensure!(current == scope, "Checkout changed");
        self.authorize(RENAME)?;
        let result =
            pilsner_workspaces::branches::rename_current(&scope.root, &scope.blocked, &name).await;
        let branch = result.as_ref().ok().cloned();
        let ids = self
            .host
            .db
            .call(move |db| {
                let ids = if let Some(name) = &branch {
                    db.update_checkout_branch(&cwd, name)?
                } else {
                    Vec::new()
                };
                db.finish_checkout_edit(
                    CheckoutEdit::Rename,
                    &key,
                    branch.is_none().then_some("UNKNOWN"),
                )?;
                Ok(ids)
            })
            .await?;
        Ok((Some(result?), ids))
    }
}
