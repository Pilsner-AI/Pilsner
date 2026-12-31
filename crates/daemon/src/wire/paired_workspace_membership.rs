//! Workspace roles for device identities from this host's live pairing registry.

use super::{Host, access::Principal, pairing, session_frame};
use anyhow::{Context, Result, ensure};
use pilsner_domain::{
    Workspace,
    collaboration::{CollaborationRole, CollaborationSubjectKind, WorkspaceMembership},
};
use pilsner_host_links::{Device, Scope};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

const LIST: &str = "workspace.collaboration.paired_devices.list.request";
const CHANGE: &str = "workspace.collaboration.paired_devices.change.request";
const UNAVAILABLE: &str = "Paired workspace membership is unavailable on this connection.";

pub(super) fn handles(kind: &str) -> bool {
    matches!(kind, LIST | CHANGE)
}

pub(super) fn available(host: &Host, actor: &Principal, local_owner: bool) -> bool {
    pairing::local_authority(host, actor, local_owner)
        && [LIST, CHANGE].into_iter().all(|method| {
            actor
                .check(host.policy.as_ref(), method, &Value::Null)
                .is_ok()
        })
}

pub(super) async fn reply(
    host: &Arc<Host>,
    actor: &Principal,
    local_owner: bool,
    request: &Value,
    frame_bytes: usize,
) -> Value {
    let id = &request["requestId"];
    let kind = request["type"].as_str().unwrap_or_default();
    let result = apply(host, actor, local_owner, request, kind, frame_bytes).await;
    match result {
        Ok(mut payload) => {
            payload["requestId"] = id.clone();
            session_frame(&kind.replace(".request", ".response"), payload)
        }
        Err(error) => session_frame(
            "rpc_error",
            json!({"requestId":id,"requestType":kind,"error":error.to_string()}),
        ),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Selection {
    device_id: String,
    device_name: String,
    granted_at: i64,
    workspace_name: String,
    workspace_directory: String,
    expected_membership_id: Option<String>,
    expected_role: Option<CollaborationRole>,
    expected_revision: Option<i64>,
    active: bool,
    role: Option<CollaborationRole>,
}

fn live_interact(device: &Device) -> bool {
    device.scope == Scope::Interact && device.revoked_at.is_none()
}

fn membership_active(membership: &WorkspaceMembership, now: chrono::DateTime<chrono::Utc>) -> bool {
    !membership.revoked
        && membership.expires_at.as_deref().is_none_or(|expiry| {
            chrono::DateTime::parse_from_rfc3339(expiry).is_ok_and(|expiry| expiry > now)
        })
}

fn workspace_binding(workspace: &Workspace) -> Value {
    json!({
        "id": workspace.id, "workspaceId": workspace.id,
        "projectId": workspace.project_id, "cwd": workspace.cwd,
    })
}

async fn apply(
    host: &Arc<Host>,
    actor: &Principal,
    local_owner: bool,
    request: &Value,
    kind: &str,
    frame_bytes: usize,
) -> Result<Value> {
    ensure!(
        pairing::local_authority(host, actor, local_owner),
        "{UNAVAILABLE}"
    );
    ensure!(
        frame_bytes <= 32 * 1024
            && pairing::valid_id(&request["requestId"])
            && pairing::valid_id(&request["workspaceId"]),
        "Invalid paired workspace membership request."
    );
    let selection = if kind == CHANGE {
        // Require explicit nulls for a first grant or a revocation.
        let selection = &request["selection"];
        ensure!(
            [
                "expectedMembershipId",
                "expectedRole",
                "expectedRevision",
                "role"
            ]
            .iter()
            .all(|key| selection.get(*key).is_some()),
            "Missing paired membership confirmation."
        );
        let selection: Selection = serde_json::from_value(selection.clone())
            .context("Invalid paired membership confirmation.")?;
        ensure!(
            matches!(
                selection.role,
                Some(CollaborationRole::Editor | CollaborationRole::Admin) | None
            ) && selection
                .expected_revision
                .is_none_or(|revision| revision > 0),
            "Invalid paired workspace role or revision."
        );
        Some(selection)
    } else {
        None
    };
    let workspace_id = request["workspaceId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let authority = host.clone();
    let actor = actor.clone();
    let kind = kind.to_owned();
    let request = request.clone();
    host.db
        .call(move |db| {
            ensure!(
                pairing::local_authority(&authority, &actor, local_owner),
                "{UNAVAILABLE}"
            );
            let workspace = db
                .workspace(&workspace_id)
                .context("Workspace unavailable.")?;
            ensure!(!workspace.archived, "Workspace unavailable.");
            let binding = workspace_binding(&workspace);
            actor.check(authority.policy.as_ref(), "workspace.get", &binding)?;
            let mut checked = request;
            checked["projectId"] = binding["projectId"].clone();
            checked["cwd"] = binding["cwd"].clone();
            actor.check(authority.policy.as_ref(), &kind, &checked)?;

            // Keep the current issuer in place for the registry read and workspace write.
            let issuer = authority.pairing_issuer.borrow();
            let issuer = issuer
                .as_ref()
                .context("Device pairing is disabled on this host.")?;
            let devices = issuer.devices().context("Could not read paired devices.")?;
            let now = chrono::Utc::now();
            let Some(review) = selection else {
                let memberships: HashMap<_, _> = db
                    .collaboration_memberships(&workspace.id)?
                    .into_iter()
                    .map(|row| (row.subject_id.clone(), row))
                    .collect();
                let devices = devices
                    .into_iter()
                    .filter(live_interact)
                    .filter_map(|device| {
                        let membership = memberships.get(&device.id);
                        if membership
                            .is_some_and(|row| row.subject_kind != CollaborationSubjectKind::Device)
                        {
                            return None;
                        }
                        Some(json!({
                            "id": device.id, "name": device.name, "grantedAt": device.granted_at,
                            "active": membership.is_some_and(|row| membership_active(row, now)),
                            "membership": membership,
                        }))
                    })
                    .collect::<Vec<_>>();
                return Ok(json!({
                    "workspaceId": workspace.id, "workspaceName": workspace.name,
                    "workspaceDirectory": workspace.cwd, "devices": devices,
                }));
            };

            let device = devices
                .into_iter()
                .find(|device| {
                    device.id == review.device_id
                        && device.name == review.device_name
                        && device.granted_at == review.granted_at
                        && live_interact(device)
                })
                .context("This device no longer has the reviewed Interact pairing.")?;
            ensure!(
                workspace.name == review.workspace_name
                    && workspace.cwd == review.workspace_directory,
                "This workspace changed; refresh and review it again."
            );
            let current = db.collaboration_membership(&workspace.id, &device.id)?;
            ensure!(
                current
                    .as_ref()
                    .is_none_or(|row| row.subject_kind == CollaborationSubjectKind::Device)
                    && current.as_ref().map(|row| &row.id)
                        == review.expected_membership_id.as_ref()
                    && current.as_ref().map(|row| row.role) == review.expected_role
                    && current.as_ref().map(|row| row.revision) == review.expected_revision
                    && current
                        .as_ref()
                        .is_some_and(|row| membership_active(row, now))
                        == review.active,
                "This membership changed; refresh and review it again."
            );
            let membership = db.change_paired_workspace_membership(
                &workspace.id,
                &device.id,
                current.as_ref(),
                review.active,
                review.role,
                &now.to_rfc3339(),
            )?;
            Ok(json!({ "membership": membership }))
        })
        .await
}
