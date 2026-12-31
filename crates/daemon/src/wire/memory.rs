use super::{RequestCapabilities, collaboration_actor_id, collaboration_role_for};
use crate::{Host, access::Principal};
use anyhow::{Context, Result, ensure};
use chrono::{NaiveDate, SecondsFormat, Utc};
use pilsner_domain::memory::{MemoryExportScope, MemoryRecord, MemoryRetentionBatch, MemoryScope};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PREVIEW_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_PENDING_PREVIEWS: usize = 128;

pub(super) const SHARED_EXPORT: &str = "workspace.memory.shared.export.request";

/// The access hint grants nothing by itself. Resolve the actual device role
/// and both paired and underlying policies again before reading and publishing.
pub(super) fn export_grant(
    h: &Host,
    device: &Principal,
    member: &pilsner_domain::collaboration::WorkspaceMembership,
) -> Result<Value> {
    ensure!(
        member.role.can_manage_members() && !member.revoked,
        "paired admin required"
    );
    for method in [
        "workspace.memory.access.request",
        "workspace.memory.shared.access.request",
        "workspace.memory.shared.search.request",
        "workspace.memory.search.request",
        SHARED_EXPORT,
        "workspace.memory.export.request",
    ] {
        device.check(
            h.policy.as_ref(),
            method,
            &json!({
                "type":method, "workspaceId":member.workspace_id, "scope":"shared",
            }),
        )?;
    }
    Ok(json!({"membershipId":member.id,"revision":member.revision}))
}

fn paired_memory_policy(
    host: &Host,
    device: &Principal,
    request: &Value,
    workspace: &str,
) -> Result<()> {
    let method = if request["type"] == "workspace.memory.shared.search.request" {
        "workspace.memory.search.request"
    } else {
        "workspace.memory.access.request"
    };
    let mut scoped = request.clone();
    scoped["type"] = json!(method);
    scoped["workspaceId"] = json!(workspace);
    device.check(host.policy.as_ref(), method, &scoped)
}

pub(crate) async fn paired_request(
    h: &Arc<Host>,
    device: &Principal,
    request: &Value,
) -> Result<Value> {
    ensure!(
        device.origin == crate::access::Origin::Device,
        "paired memory unavailable"
    );
    pilsner_host_links::Operation::memory(request.clone())?;
    if request["type"] == SHARED_EXPORT {
        let actor = device
            .session
            .as_deref()
            .context("missing paired device")?
            .to_owned();
        let records = super::paired_workspace_read::read_checked(
            h,
            device,
            request,
            &[],
            |db, _, _, _, workspace| db.export_published_memory(workspace),
            move |db, request, workspace| {
                db.audit_paired_memory_export(
                    workspace,
                    &actor,
                    request["exportGrant"]["membershipId"]
                        .as_str()
                        .context("missing membership")?,
                    request["exportGrant"]["revision"]
                        .as_i64()
                        .context("missing membership revision")?,
                    &Utc::now().to_rfc3339(),
                )
            },
        )
        .await?;
        return Ok(super::session_frame(
            "workspace.memory.shared.export.response",
            json!({
                "workspaceId":request["workspaceId"], "requestId":request["requestId"],
                "scope":"shared", "exportGrant":request["exportGrant"], "records":records,
            }),
        ));
    }
    let search = request["type"] == "workspace.memory.shared.search.request";
    let methods: &[&str] = if search {
        &["workspace.memory.search.request"]
    } else {
        &["workspace.memory.access.request"]
    };
    let mut payload = super::paired_workspace_read::read(h, device, request, methods, move |db, h, device, request, workspace| {
        if search {
            let query = bounded_string(request, "query", 256)?;
            let limit = request["limit"].as_u64().unwrap_or(12) as u32;
            Ok(json!({"workspaceId":workspace,"hits":db.search_published_memory(workspace,query,limit)?}))
        } else {
            let probe = json!({"type":"workspace.memory.shared.search.request","workspaceId":workspace});
            let can_search = device.check(h.policy.as_ref(), "workspace.memory.shared.search.request", &probe).is_ok()
                && paired_memory_policy(h, device, &probe, workspace).is_ok();
            let mut access = json!({"workspaceId":workspace,"canSearch":can_search});
            if can_search
                && let Some(subject) = device.session.as_deref()
                && let Some(member) = db.collaboration_membership(workspace, subject)?
                && let Ok(grant) = export_grant(h, device, &member)
            {
                access["exportGrant"] = grant;
            }
            Ok(access)
        }
    }).await?;
    payload["requestId"] = request["requestId"].clone();
    Ok(super::session_frame(
        if search {
            "workspace.memory.shared.search.response"
        } else {
            "workspace.memory.shared.access.response"
        },
        payload,
    ))
}

struct Preview {
    actor: String,
    workspace_id: String,
    before: String,
    batch: MemoryRetentionBatch,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct Previews(Mutex<HashMap<String, Preview>>);

impl Previews {
    fn insert(&self, mut preview: Preview) -> Result<String> {
        let now = Instant::now();
        let mut pending = self.0.lock().unwrap();
        pending.retain(|_, existing| existing.expires > now);
        ensure!(
            pending.len() < MAX_PENDING_PREVIEWS,
            "too many pending memory previews; try again later"
        );
        let token = pilsner_domain::id("memory_preview");
        preview.expires = now + PREVIEW_TTL;
        pending.insert(token.clone(), preview);
        Ok(token)
    }

    fn take(&self, token: &str, actor: &str, workspace_id: &str) -> Result<Preview> {
        let mut pending = self.0.lock().unwrap();
        pending.retain(|_, existing| existing.expires > Instant::now());
        ensure!(
            pending
                .get(token)
                .is_some_and(|p| p.actor == actor && p.workspace_id == workspace_id),
            "memory preview missing or expired; preview retention again"
        );
        Ok(pending.remove(token).expect("preview checked under lock"))
    }
}

fn bounded_string<'a>(input: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    let value = input[key]
        .as_str()
        .with_context(|| format!("missing or invalid {key}"))?;
    ensure!(
        !value.trim().is_empty() && value.len() <= max,
        "invalid {key}"
    );
    Ok(value)
}

fn revision(input: &Value, key: &str) -> Result<i64> {
    input[key]
        .as_i64()
        .filter(|r| (1..=9_007_199_254_740_991).contains(r))
        .with_context(|| format!("missing or invalid {key}"))
}

fn date(input: &Value) -> Result<&str> {
    let date = bounded_string(input, "before", 10)?;
    let parsed = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .context("invalid retention cutoff; use YYYY-MM-DD in UTC")?;
    ensure!(
        parsed.format("%Y-%m-%d").to_string() == date && date.as_bytes()[0..4] != *b"0000",
        "invalid retention cutoff; use YYYY-MM-DD in UTC"
    );
    ensure!(
        parsed <= Utc::now().date_naive(),
        "retention cutoff cannot be in the future"
    );
    Ok(date)
}

fn checked_workspace(
    h: &Host,
    principal: &Principal,
    kind: &str,
    request: &Value,
    workspace_id: &str,
) -> Result<()> {
    let mut scoped = request.clone();
    scoped["workspaceId"] = json!(workspace_id);
    principal.check(h.policy.as_ref(), kind, &scoped)
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}

pub(super) async fn handle(
    h: &Arc<Host>,
    principal: &Principal,
    request: &Value,
    kind: &str,
    capabilities: RequestCapabilities,
) -> Result<(&'static str, Value)> {
    bounded_string(request, "requestId", 256)?;
    let local = capabilities.local_owner;
    match kind {
        "workspace.memory.access.request" => {
            let workspace = bounded_string(request, "workspaceId", 256)?;
            principal.check(h.policy.as_ref(), kind, request)?;
            let role = collaboration_role_for(h, principal, capabilities, workspace).await?;
            h.db.call({
                let workspace = workspace.to_owned();
                move |db| db.workspace(&workspace)
            })
            .await?;
            let input = |method: &str| json!({"type": method, "workspaceId": workspace});
            let allowed = |method: &str, input: Value| {
                principal.check(h.policy.as_ref(), method, &input).is_ok()
            };
            let permits = |method: &str| allowed(method, input(method));
            let export = |scope: &str| {
                let method = "workspace.memory.export.request";
                let mut arguments = input(method);
                arguments["scope"] = json!(scope);
                allowed(method, arguments)
            };
            Ok((
                "workspace.memory.access.response",
                json!({
                    "workspaceId": workspace,
                    "canSearch": role.can_view() && permits("workspace.memory.search.request"),
                    "canCreateLocal": local && role.can_edit() && permits("workspace.memory.create.request"),
                    "canExportLocal": local && role.can_edit() && export("local"),
                    "canExportShared": role.can_manage_members() && export("shared"),
                    "canRetainLocal": local && role.can_edit()
                        && permits("workspace.memory.retention.preview.request")
                        && permits("workspace.memory.retention.apply.request"),
                    "canPromote": local && role.can_edit() && permits("workspace.memory.promote.request"),
                    "canCompact": role.can_edit() && permits("workspace.memory.compact.request"),
                    "canDelete": role.can_edit() && permits("workspace.memory.delete.request"),
                }),
            ))
        }
        "workspace.memory.create.request" => {
            ensure!(
                local,
                "creating local memory requires a local workspace operator"
            );
            let mut record: MemoryRecord = serde_json::from_value(request["record"].clone())
                .context("invalid memory record")?;
            checked_workspace(h, principal, kind, request, &record.workspace_id)?;
            record.revision = 1;
            record.created_at = now();
            record.updated_at.clone_from(&record.created_at);
            let stored = h.db.call(move |db| db.create_memory(&record)).await?;
            Ok((
                "workspace.memory.create.response",
                json!({"record": stored}),
            ))
        }
        "workspace.memory.search.request" => {
            let workspace_id = bounded_string(request, "workspaceId", 256)?.to_owned();
            principal.check(h.policy.as_ref(), kind, request)?;
            collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            let query = bounded_string(request, "query", 512)?.to_owned();
            let limit = match request.get("limit") {
                Some(limit) => limit
                    .as_u64()
                    .filter(|n| (1..=100).contains(n))
                    .context("invalid memory search limit")? as u32,
                None => 20,
            };
            let hits =
                h.db.call(move |db| {
                    db.workspace(&workspace_id)?;
                    db.search_memory(&workspace_id, &query, limit, !local)
                })
                .await?;
            Ok((
                "workspace.memory.search.response",
                json!({"workspaceId": request["workspaceId"], "hits": hits}),
            ))
        }
        "workspace.memory.promote.request"
        | "workspace.memory.delete.request"
        | "workspace.memory.compact.request" => {
            let compact = kind == "workspace.memory.compact.request";
            let promote = kind == "workspace.memory.promote.request";
            if promote {
                ensure!(
                    local,
                    "promoting local memory requires a local workspace operator"
                );
            }
            let id = bounded_string(
                if compact { &request["record"] } else { request },
                if compact { "id" } else { "memoryId" },
                256,
            )?
            .to_owned();
            let record =
                h.db.call({
                    let id = id.clone();
                    move |db| db.memory(&id)
                })
                .await
                .map_err(|_| anyhow::anyhow!("memory not found"))?;
            ensure!(
                local || record.scope == MemoryScope::Shared,
                "memory not found"
            );
            if compact {
                ensure!(
                    request["record"]["workspaceId"].as_str() == Some(&record.workspace_id),
                    "memory not found in this workspace"
                );
            }
            checked_workspace(h, principal, kind, request, &record.workspace_id)?;
            let role =
                collaboration_role_for(h, principal, capabilities, &record.workspace_id).await?;
            ensure!(role.can_edit(), "changing memory requires an editor role");
            if compact {
                let expected = revision(request, "expectedRevision")?;
                let title = bounded_string(&request["record"], "title", 256)?.to_owned();
                let body = bounded_string(&request["record"], "body", 64 * 1024)?.to_owned();
                let stored = h
                    .db
                    .call(move |db| db.compact_memory(&record, &title, &body, &now(), expected))
                    .await?;
                Ok((
                    "workspace.memory.compact.response",
                    json!({"record": stored}),
                ))
            } else if promote {
                let promoted =
                    h.db.call(move |db| db.promote_memory(&record, &now()))
                        .await?;
                Ok((
                    "workspace.memory.promote.response",
                    json!({"record": promoted}),
                ))
            } else {
                let expected = revision(request, "expectedRevision")?;
                let deleted =
                    h.db.call(move |db| db.delete_memory(&record, expected))
                        .await?;
                Ok((
                    "workspace.memory.delete.response",
                    json!({"memoryId": request["memoryId"], "deleted": deleted}),
                ))
            }
        }
        "workspace.memory.export.request" => {
            let workspace_id = bounded_string(request, "workspaceId", 256)?.to_owned();
            let scope: MemoryExportScope = serde_json::from_value(request["scope"].clone())
                .context("invalid memory export scope")?;
            principal.check(h.policy.as_ref(), kind, request)?;
            let role = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            match scope {
                MemoryExportScope::Local => ensure!(
                    local,
                    "local memory export requires a local workspace operator"
                ),
                MemoryExportScope::Shared => ensure!(
                    role.can_manage_members(),
                    "shared memory export requires an admin role"
                ),
            }
            let records =
                h.db.call(move |db| {
                    db.workspace(&workspace_id)?;
                    db.export_memory(&workspace_id, scope)
                })
                .await?;
            Ok((
                "workspace.memory.export.response",
                json!({"workspaceId": request["workspaceId"], "scope": scope, "records": records}),
            ))
        }
        "workspace.memory.retention.preview.request" => {
            ensure!(
                local,
                "memory retention requires a local workspace operator"
            );
            let workspace_id = bounded_string(request, "workspaceId", 256)?.to_owned();
            let before = date(request)?.to_owned();
            principal.check(h.policy.as_ref(), kind, request)?;
            let actor = collaboration_actor_id(principal, capabilities)?;
            let batch =
                h.db.call({
                    let (workspace_id, before) = (workspace_id.clone(), before.clone());
                    move |db| {
                        db.workspace(&workspace_id)?;
                        db.preview_memory_retention(&workspace_id, &before)
                    }
                })
                .await?;
            let mut payload = json!({"workspaceId": workspace_id, "before": before, "entries": batch.entries, "hasMore": batch.has_more, "previewToken": null});
            if !batch.entries.is_empty() {
                payload["previewToken"] = json!(h.memory_previews.insert(Preview {
                    actor,
                    workspace_id,
                    before,
                    batch,
                    expires: Instant::now(),
                })?);
            }
            Ok(("workspace.memory.retention.preview.response", payload))
        }
        "workspace.memory.retention.apply.request" => {
            ensure!(
                local,
                "memory retention requires a local workspace operator"
            );
            let workspace_id = bounded_string(request, "workspaceId", 256)?.to_owned();
            let token = bounded_string(request, "previewToken", 64)?;
            principal.check(h.policy.as_ref(), kind, request)?;
            let actor = collaboration_actor_id(principal, capabilities)?;
            let preview = h.memory_previews.take(token, &actor, &workspace_id)?;
            let (actor, policy, inputs) = (principal.clone(), h.policy.clone(), request.clone());
            let deleted =
                h.db.call(move |db| {
                    actor.check(
                        policy.as_ref(),
                        "workspace.memory.retention.apply.request",
                        &inputs,
                    )?;
                    db.apply_memory_retention(&workspace_id, &preview.before, &preview.batch)
                })
                .await?;
            Ok((
                "workspace.memory.retention.apply.response",
                json!({"workspaceId": request["workspaceId"], "deleted": deleted}),
            ))
        }
        _ => unreachable!("memory wire routing"),
    }
}
