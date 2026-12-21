//! Forge tools may block on a remote service. Keep them off the socket loop,
//! and check both the registered checkout and the reader on delivery.
use super::{Host, protocol_error};
use crate::{access::Principal, checkout_scope::Scope, password};
use anyhow::{Context, Result, ensure};
use pilsner_forge::ForgeBridge;
use serde_json::{Value, json};
use std::sync::Arc;

const PR: &str = "checkout_pr_status_request";

pub(super) struct Read {
    request: Value,
    scope: Scope,
    bridge: ForgeBridge,
    frame: Value,
}

fn authorize(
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
    let bridge = host.config.read().await.forge.clone();
    authorize(host, actor, lease, &request)?;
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
        self,
        host: &Host,
        actor: &Principal,
        lease: Option<&password::Lease>,
    ) -> Value {
        if self.current(host, actor, lease).await.is_err() {
            return protocol_error(&self.request["requestId"], "Forge access changed");
        }
        self.frame
    }
}

pub(super) async fn attach(
    host: &Host,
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
    }
    let mut local = request;
    local["type"] = json!("checkout_status_request");
    actor
        .check(host.policy.as_ref(), "checkout_status_request", &local)
        .ok()?;
    Some(status)
}
