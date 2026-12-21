//! Checkout status is a local read. Never expose the configured remote URL.
use super::{Host, managed, protocol_error, session_frame};
use crate::{access::Principal, password};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

pub(super) const REQUEST: &str = "checkout_status_request";

#[derive(PartialEq, Eq)]
struct Registration {
    root: PathBuf,
    project: String,
    workspace: Option<String>,
    base: Option<String>,
    main: Option<String>,
    blocked: Vec<PathBuf>,
}

impl Registration {
    async fn resolve(host: &Host, cwd: &str) -> Result<Self> {
        ensure!(!cwd.is_empty() && cwd.len() <= 4096, "Invalid checkout");
        let root = PathBuf::from(cwd);
        ensure!(
            root.is_absolute() && tokio::fs::canonicalize(&root).await? == root,
            "Checkout moved"
        );
        let home = host.home.clone();
        let cwd = cwd.to_owned();
        host.db
            .call(move |db| {
                let mut blocked = db.nested_checkout_roots(&root)?;
                let active = db.index_scopes(Some(&cwd), 1)?.pop();
                if !active
                    .as_ref()
                    .is_some_and(|w| managed::is_managed(&home, w))
                {
                    ensure!(!root.starts_with(&home), "Private daemon path");
                    blocked.push(home);
                }
                let (project, workspace, base, main) = if let Some(w) = active {
                    let base = if w.kind == "worktree" {
                        db.checkout_base(&w.id)?
                    } else {
                        None
                    };
                    let main = if base.is_some() {
                        Some(db.project(&w.project_id)?.root)
                    } else {
                        None
                    };
                    (w.project_id, Some(w.id), base, main)
                } else {
                    (
                        db.settings_project(&cwd)?.context("No active project")?,
                        None,
                        None,
                        None,
                    )
                };
                Ok(Self {
                    root,
                    project,
                    workspace,
                    base,
                    main,
                    blocked,
                })
            })
            .await
    }

    fn input(&self, id: &Value) -> Value {
        json!({"type":REQUEST,"cwd":self.root,"requestId":id,"projectId":self.project,"workspaceId":self.workspace})
    }

    async fn snapshot(&self, host: &Host, id: &Value) -> Result<Value> {
        let is_git = tokio::fs::try_exists(self.root.join(".git")).await?;
        let mut status = json!({"cwd":self.root,"requestId":id,"error":null,"isGit":is_git,"isPaseoOwnedWorktree":false,
            "repoRoot":null,"currentBranch":null,"isDirty":null,"baseRef":null,"aheadBehind":null,
            "aheadOfOrigin":null,"behindOfOrigin":null,"hasRemote":false,"remoteUrl":null});
        if !is_git {
            return Ok(status);
        }
        let (facts, origin) = pilsner_workspace_bridge::history::checkout_snapshot(
            &self.root,
            &self.blocked,
            self.base.as_deref(),
        )
        .await?;
        let Value::Object(facts) = facts else {
            anyhow::bail!("Missing checkout facts")
        };
        status.as_object_mut().expect("status object").extend(facts);
        status["repoRoot"] = json!(self.root);
        if let Some(main) = &self.main {
            status["isPaseoOwnedWorktree"] = json!(true);
            status["mainRepoRoot"] = json!(main);
            if status["baseRef"].is_null() {
                status["baseRef"] = json!(self.base);
            }
        }
        if let Some(origin) = origin
            && let Some(repo) = host.config.read().await.forge.web_repository(&origin)
        {
            status["remoteUrl"] = json!(format!("https://{}/{}", repo.host(), repo.project_path()));
            status["forgeWeb"] = json!({"host":repo.host()});
        }
        Ok(status)
    }
}

pub(super) async fn filter_actions(
    host: &Host,
    actor: &Principal,
    input: &Value,
    status: &mut Value,
) {
    if !status["isGit"].as_bool().unwrap_or_default() {
        return;
    }
    let settings = host.config.read().await;
    let trusted = input["workspaceId"]
        .as_str()
        .is_some_and(|id| settings.trusted_workspaces.iter().any(|s| s == id));
    let allowed = |method: &str| actor.check(host.policy.as_ref(), method, input).is_ok();
    let enabled = trusted
        && settings.forge.watch_enabled()
        && settings.config.forge.git.is_some()
        && !status["remoteUrl"].is_null()
        && allowed("forge.inspect");
    if !enabled
        || !settings.forge.writes_enabled()
        || !allowed(super::forge_write::PUSH)
        || !allowed("forge.edit")
    {
        status["pushRemote"] = Value::Null;
        status["firstPushRemote"] = Value::Null;
    }
    if !enabled || !allowed(super::forge_write::PULL) || !allowed("git.fetch") {
        status["pullRemote"] = Value::Null;
    }
}

pub(super) async fn edit_event(host: &Host, actor: &Principal, m: &Value) -> Result<Value> {
    let cwd = m["cwd"].as_str().context("Missing checkout")?;
    let entry = Registration::resolve(host, cwd).await?;
    let input = entry.input(&m["requestId"]);
    actor.check(host.policy.as_ref(), REQUEST, &input)?;
    let status = entry.snapshot(host, &m["requestId"]).await?;
    ensure!(
        Registration::resolve(host, cwd).await? == entry,
        "Checkout changed"
    );
    actor.check(host.policy.as_ref(), REQUEST, &input)?;
    Ok(json!({"checkoutChanged":status,"checkoutWorkspace":entry.workspace}))
}

pub(super) async fn checkout(host: &Host, m: &Value) -> Result<Value> {
    let cwd = m["cwd"].as_str().context("Missing checkout")?;
    let entry = Registration::resolve(host, cwd).await?;
    entry.snapshot(host, &m["requestId"]).await
}

pub(super) async fn reply(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    m: Value,
) -> Value {
    let id = &m["requestId"];
    let result: Result<Value> = async {
        let _permit = host.history_reads.try_acquire()?;
        let cwd = m["cwd"].as_str().context("Missing checkout")?;
        let entry = Registration::resolve(&host, cwd).await?;
        let input = entry.input(id);
        let check = || {
            ensure!(!*host.stop.borrow(), "Stopping");
            if let Some(lease) = &lease {
                ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
            }
            actor.check(host.policy.as_ref(), "connect", &Value::Null)?;
            actor.check(host.policy.as_ref(), REQUEST, &input)
        };
        check()?;
        let mut status = entry.snapshot(&host, id).await?;
        ensure!(
            Registration::resolve(&host, cwd).await? == entry,
            "Checkout changed"
        );
        filter_actions(&host, &actor, &input, &mut status).await;
        check()?;
        Ok(session_frame("checkout_status_response", status))
    }
    .await;
    result.unwrap_or_else(|_| protocol_error(id, "Checkout status unavailable"))
}
