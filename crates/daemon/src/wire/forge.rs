//! Forge tools may block on a remote service. Keep them off the socket loop,
//! and check both the registered checkout and the reader on delivery.
use super::{Host, protocol_error};
use crate::{access::Principal, checkout_scope::Scope, password};
use anyhow::{Context, Result, ensure};
use pilsner_forge::ForgeBridge;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const PR: &str = "checkout_pr_status_request";

pub(crate) async fn poll_auto_archive(host: Arc<Host>) {
    if host.remote_listener {
        return;
    }
    let actor = Principal {
        origin: crate::access::Origin::Local,
        session: None,
    };
    let mut stop = host.stop.subscribe();
    let mut ticks = tokio::time::interval(Duration::from_secs(30));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut after = String::new();
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return,
            _ = ticks.tick() => {}
        }
        let config = host.config.read().await;
        if !config.auto_archive_after_merge || !config.forge.watch_enabled() {
            after.clear();
            continue;
        }
        drop(config);
        let cursor = after.clone();
        let Ok(rows) = host.db.call(move |db| db.merge_archive_scan(&cursor)).await else {
            continue;
        };
        if rows.is_empty() {
            after.clear();
        }
        for workspace in rows {
            after = workspace.id.clone();
            if !managed_for_archive(&host, &workspace).await {
                continue;
            }
            let request = status_request(
                &json!(workspace.cwd),
                &json!("merge-archive-scan"),
                &json!(workspace.id),
            );
            let inspect = async {
                let read = run(&host, &actor, None, request).await?;
                let revision = read.current(&host, &actor, None).await?;
                Ok::<_, anyhow::Error>((read, revision))
            };
            let result = tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => return,
                result = inspect => result,
            };
            if let Ok((read, revision)) = result {
                let status = &read.frame["message"]["payload"]["status"];
                if let Err(error) = host
                    .archive_after_merge(&actor, workspace, &revision, status)
                    .await
                {
                    tracing::debug!(%error, "merged workspace archive check skipped");
                }
            }
        }
    }
}

async fn managed_for_archive(host: &Host, workspace: &pilsner_storage::Workspace) -> bool {
    host.config.read().await.auto_archive_after_merge
        && super::managed::is_managed(&host.home, workspace)
}

pub(super) struct Read {
    request: Value,
    scope: Scope,
    bridge: ForgeBridge,
    frame: Value,
}

pub(super) fn authorize(
    host: &Host,
    actor: &Principal,
    lease: Option<&password::Lease>,
    request: &Value,
) -> Result<()> {
    ensure!(!*host.stop.borrow(), "Stopping");
    if let Some(lease) = lease {
        ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
    }
    let policy = host.policy.as_ref();
    actor.check(policy, "connect", &Value::Null)?;
    actor.check(
        policy,
        request["type"].as_str().context("Missing method")?,
        request,
    )?;
    actor.check(policy, "forge.inspect", request)
}

async fn filter_actions(host: &Host, actor: &Principal, request: &Value, status: &mut Value) {
    if !status.is_object() {
        return;
    }
    let config = host.config.read().await;
    let trusted = request["workspaceId"]
        .as_str()
        .is_some_and(|id| config.trusted_workspaces.iter().any(|entry| entry == id));
    if !trusted
        || !config.forge.writes_enabled()
        || [
            "forge.edit",
            super::forge_write::MERGE,
            super::forge_write::AUTO,
        ]
        .iter()
        .any(|method| actor.check(host.policy.as_ref(), method, request).is_err())
    {
        ForgeBridge::hide_merge_actions(status);
    }
}

fn status_request(cwd: &Value, id: &Value, workspace: &Value) -> Value {
    json!({"type":PR,"cwd":cwd,"workspaceId":workspace,"requestId":id})
}

async fn run(
    host: &Host,
    actor: &Principal,
    lease: Option<&password::Lease>,
    mut request: Value,
) -> Result<Read> {
    let _permit = host.forge_reads.try_acquire()?;
    let cwd = request["cwd"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .context("Missing checkout")?;
    // Only internally constructed refresh requests carry a workspace ID.
    let selected = request["workspaceId"].as_str().map(str::to_owned);
    let scope = Scope::resolve(host, cwd.to_owned(), selected).await?;
    ensure!(
        tokio::fs::canonicalize(&scope.root).await? == scope.root,
        "Checkout moved"
    );
    request["workspaceId"] = json!(scope.id);
    authorize(host, actor, lease, &request)?;
    let mut bridge = host.config.read().await.forge.clone();
    if bridge.watch_enabled()
        && pilsner_workspace_bridge::history::require_checkout_root(&scope.root)
            .await
            .is_err()
    {
        bridge = bridge.without_remote();
    }
    let frame = bridge
        .handle_wire(&scope.root, &request)
        .await?
        .context("Unknown request")?;
    Ok(Read {
        request,
        scope,
        bridge,
        frame,
    })
}

pub(super) async fn read(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    mut request: Value,
) -> Result<Read, Value> {
    // Do not let caller-provided identity or unrelated options reach policy.
    request
        .as_object_mut()
        .expect("wire request")
        .retain(|k, _| {
            matches!(
                k.as_str(),
                "type"
                    | "cwd"
                    | "requestId"
                    | "query"
                    | "kinds"
                    | "limit"
                    | "prNumber"
                    | "repoOwner"
                    | "repoName"
                    | "checkRunId"
                    | "workflowRunId"
                    | "changeRequestNumber"
            )
        });
    let id = request["requestId"].clone();
    run(&host, &actor, lease.as_ref(), request)
        .await
        .map_err(|_| {
            protocol_error(
                &id,
                "Forge unavailable: workspace directory not registered or access denied",
            )
        })
}

impl Read {
    async fn current(
        &self,
        host: &Host,
        actor: &Principal,
        lease: Option<&password::Lease>,
    ) -> Result<String> {
        let cwd = self.request["cwd"].as_str().context("Missing checkout")?;
        let current = Scope::resolve(host, cwd.to_owned(), Some(self.scope.id.clone())).await?;
        ensure!(
            current == self.scope && tokio::fs::canonicalize(&current.root).await? == current.root,
            "Checkout changed"
        );
        let config = host.config.read().await;
        ensure!(
            config.forge.same_configuration(&self.bridge),
            "Configuration changed"
        );
        authorize(host, actor, lease, &self.request)?;
        Ok(config.forge_revision.clone())
    }

    pub(super) async fn deliver(
        mut self,
        host: &Host,
        actor: &Principal,
        lease: Option<&password::Lease>,
    ) -> Value {
        if self.request["type"] == PR {
            filter_actions(
                host,
                actor,
                &self.request,
                &mut self.frame["message"]["payload"]["status"],
            )
            .await;
        }
        if self.current(host, actor, lease).await.is_err() {
            return protocol_error(&self.request["requestId"], "Forge access changed");
        }
        self.frame
    }
}

pub(super) async fn attach(
    host: &Arc<Host>,
    actor: &Principal,
    lease: Option<&password::Lease>,
    event: &mut Value,
) {
    if !host.config.read().await.forge.watch_enabled() {
        return;
    }
    let local = &event["checkoutChanged"];
    let request = status_request(
        &local["cwd"],
        &local["requestId"],
        &event["checkoutWorkspace"],
    );
    if let Ok(read) = run(host, actor, lease, request).await
        && read.request["workspaceId"] == event["checkoutWorkspace"]
        && let Ok(revision) = read.current(host, actor, lease).await
    {
        event["forgeRevision"] = json!(revision);
        event["checkoutChanged"]["prStatus"] = read.frame["message"]["payload"].clone();
        let status = &read.frame["message"]["payload"]["status"];
        if status["isMerged"] == true && host.config.read().await.auto_archive_after_merge {
            let id = read.scope.id.clone();
            if let Ok(workspace) = host.db.call(move |db| db.workspace(&id)).await
                && let Err(error) = host
                    .archive_after_merge(actor, workspace, &revision, status)
                    .await
            {
                tracing::debug!(%error, "merged workspace was not automatically archived");
            }
        }
    }
}

pub(super) async fn for_subscriber(
    host: &Host,
    actor: &Principal,
    lease: Option<&password::Lease>,
    event: &Value,
) -> Option<Value> {
    let mut status = event.get("checkoutChanged")?.clone();
    let workspace = &event["checkoutWorkspace"];
    let request = status_request(&status["cwd"], &status["requestId"], workspace);
    if !workspace.is_null() {
        Scope::resolve(
            host,
            status["cwd"].as_str()?.to_owned(),
            Some(workspace.as_str()?.to_owned()),
        )
        .await
        .ok()?;
    }
    if status.get("prStatus").is_some()
        && (workspace.is_null()
            || event["forgeRevision"] != host.config.read().await.forge_revision
            || authorize(host, actor, lease, &request).is_err())
    {
        status.as_object_mut()?.remove("prStatus");
    } else if status.get("prStatus").is_some() {
        filter_actions(host, actor, &request, &mut status["prStatus"]["status"]).await;
    }
    let mut local = request;
    local["type"] = json!("checkout_status_request");
    actor
        .check(host.policy.as_ref(), "checkout_status_request", &local)
        .ok()?;
    super::checkout_status::filter_actions(host, actor, &local, &mut status).await;
    Some(status)
}
