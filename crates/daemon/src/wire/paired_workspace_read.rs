use super::{Host, experiments};
use crate::access::{Origin, Principal};
use anyhow::{Context, Result, ensure};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::sync::Arc;

fn grant(
    db: &Store,
    host: &Host,
    device: &Principal,
    request: &Value,
    workspace_id: &str,
    methods: &[&str],
) -> Result<(String, i64)> {
    let workspace = db.workspace(workspace_id)?;
    ensure!(!workspace.archived, "paired workspace unavailable");
    experiments::check_paired_workspace(db, host, device, request, &workspace)?;
    for method in methods {
        let mut scoped = request.clone();
        scoped["type"] = json!(method);
        scoped["workspaceId"] = json!(workspace_id);
        device.check(host.policy.as_ref(), method, &scoped)?;
    }
    let member = db
        .collaboration_membership(
            workspace_id,
            device.session.as_deref().context("device required")?,
        )?
        .context("paired workspace unavailable")?;
    ensure!(
        !member.revoked
            && member.role.can_edit()
            && member.subject_kind
                == pilsner_domain::collaboration::CollaborationSubjectKind::Device,
        "paired workspace unavailable"
    );
    if request["type"] == super::memory::SHARED_EXPORT {
        let grant = super::memory::export_grant(host, device, &member)?;
        ensure!(
            grant == request["exportGrant"],
            "paired export grant changed"
        );
    }
    Ok((member.id, member.revision))
}

pub(super) async fn read<T: Send + 'static>(
    host: &Arc<Host>,
    device: &Principal,
    request: &Value,
    methods: &'static [&'static str],
    snapshot: impl FnOnce(&Store, &Host, &Principal, &Value, &str) -> Result<T> + Send + 'static,
) -> Result<T> {
    read_checked(host, device, request, methods, snapshot, |_, _, _| Ok(())).await
}

pub(super) async fn read_checked<T: Send + 'static>(
    host: &Arc<Host>,
    device: &Principal,
    request: &Value,
    methods: &'static [&'static str],
    snapshot: impl FnOnce(&Store, &Host, &Principal, &Value, &str) -> Result<T> + Send + 'static,
    publication: impl FnOnce(&Store, &Value, &str) -> Result<()> + Send + 'static,
) -> Result<T> {
    ensure!(
        device.origin == Origin::Device,
        "paired workspace unavailable"
    );
    let workspace = request["workspaceId"]
        .as_str()
        .context("workspace required")?
        .to_owned();
    let (before, result) = host
        .db
        .call({
            let (host, device, request, workspace) = (
                host.clone(),
                device.clone(),
                request.clone(),
                workspace.clone(),
            );
            move |db| {
                let before = grant(db, &host, &device, &request, &workspace, methods)?;
                let result = snapshot(db, &host, &device, &request, &workspace)?;
                Ok((before, result))
            }
        })
        .await?;
    host.db
        .call({
            let (host, device, request) = (host.clone(), device.clone(), request.clone());
            move |db| {
                let current = grant(db, &host, &device, &request, &workspace, methods)?;
                ensure!(before == current, "paired workspace authorization changed");
                publication(db, &request, &workspace)
            }
        })
        .await?;
    Ok(result)
}

fn check_handoff_run(db: &Store, request: &Value, workspace: &str) -> Result<()> {
    let swarm = request["swarmId"]
        .as_str()
        .context("invalid swarm identity")?;
    let run = request["runId"]
        .as_str()
        .context("invalid swarm run identity")?;
    let revision = request["expectedRunRevision"]
        .as_i64()
        .context("invalid swarm run revision")?;
    db.check_swarm_handoff_run(workspace, swarm, run, revision)
}

pub(crate) async fn handoffs(
    host: &Arc<Host>,
    device: &Principal,
    request: &Value,
) -> Result<Value> {
    pilsner_host_links::Operation::swarm_handoffs(request.clone())?;
    let (handoffs, has_more) = read_checked(
        host,
        device,
        request,
        &["workspace.swarm.inspect.request"],
        |db, _, _, request, workspace| {
            check_handoff_run(db, request, workspace)?;
            db.paired_swarm_handoffs(
                request["runId"]
                    .as_str()
                    .context("invalid swarm run identity")?,
            )
        },
        check_handoff_run,
    )
    .await?;
    Ok(super::session_frame(
        "workspace.swarm.handoffs.response",
        json!({
            "requestId":request["requestId"],"workspaceId":request["workspaceId"],
            "swarmId":request["swarmId"],"runId":request["runId"],
            "revision":request["expectedRunRevision"],"handoffs":handoffs,"hasMore":has_more,
        }),
    ))
}

pub(crate) async fn packages(
    host: &Arc<Host>,
    device: &Principal,
    request: &Value,
) -> Result<Value> {
    pilsner_host_links::Operation::package_inventory(request.clone())?;
    let (packages, has_more) = read(
        host,
        device,
        request,
        &[
            "capability_packages.list.request",
            "capability_packages.lock.get.request",
        ],
        |db, _, _, _, workspace| db.paired_workspace_package_inventory(workspace),
    )
    .await?;
    Ok(super::session_frame(
        "workspace.packages.inventory.response",
        json!({
            "requestId":request["requestId"],"workspaceId":request["workspaceId"],"packages":packages,"hasMore":has_more,
        }),
    ))
}
