//! The pinned resume RPC reopens known conversations without a reload.
use super::*;
use serde::Deserialize;

const RESUME: &str = "resume_agent_request";
const CANCEL: &str = "cancel_agent_request";
const RESUME_ERROR: &str = "Could not resume the saved agent";
const CANCEL_ERROR: &str = "Could not cancel the agent";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Resume {
    #[serde(rename = "type")]
    _kind: String,
    request_id: String,
    handle: Handle,
    #[serde(default)]
    overrides: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Handle {
    provider: String,
    session_id: String,
    native_handle: Option<String>,
    // Metadata from an external handle is descriptive, never launch configuration.
    #[serde(rename = "metadata")]
    _metadata: Option<serde_json::Map<String, Value>>,
}

fn selector(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn scope(agent: &Agent) -> Value {
    json!({"id":agent.id,"agentId":agent.id,"workspaceId":agent.workspace_id,
        "provider":agent.provider,"model":agent.model})
}

fn authorize_resume(
    policy: &dyn access::AccessPolicy,
    principal: &access::Principal,
    target: &Agent,
) -> Result<()> {
    let binding = scope(target);
    for method in [
        RESUME,
        "agent.get",
        "agent.history.read",
        "fetch_agent_timeline_request",
    ] {
        principal.check(policy, method, &binding)?;
    }
    if target.archived {
        principal.check(policy, "agent.restore", &binding)?;
    }
    Ok(())
}

fn same_configuration(request: &Resume, agent: &Agent, workspace: &Workspace) -> bool {
    request.overrides.iter().all(|(name, supplied)| {
        let saved = match name.as_str() {
            "provider" => json!(agent.provider),
            "cwd" => json!(workspace.cwd),
            "model" => json!(agent.model),
            "title" => json!(agent.title),
            "modeId" => json!(agent.mode_id),
            "thinkingOptionId" => json!(agent.thinking_option_id),
            _ => return false,
        };
        saved == *supplied
    })
}

async fn resume(h: &Host, principal: &access::Principal, request: &Value) -> Result<Value> {
    let request: Resume = serde_json::from_value(request.clone())?;
    ensure!(
        selector(&request.request_id)
            && selector(&request.handle.provider)
            && selector(&request.handle.session_id)
            && request
                .handle
                .native_handle
                .as_ref()
                .is_none_or(|handle| handle == &request.handle.session_id),
        "invalid persistence handle"
    );
    let policy = h.policy.clone();
    let actor = principal.clone();
    let (target, restored) =
        h.db.call(move |db| {
            let agent =
                db.agent_for_current_session(&request.handle.provider, &request.handle.session_id)?;
            let workspace = db.workspace(&agent.workspace_id)?;
            ensure!(
                !workspace.archived && same_configuration(&request, &agent, &workspace),
                "resume requires an active workspace and saved configuration"
            );
            authorize_resume(policy.as_ref(), &actor, &agent)?;
            let restored = agent.archived;
            let target = if restored {
                ensure!(
                    db.uncertain_rewind(&agent.id)?.is_none(),
                    "conversation rewind unresolved"
                );
                db.archive_agent(&agent.id, false)?
            } else {
                agent
            };
            Ok((target, restored))
        })
        .await?;
    if restored {
        h.usage_scopes.forget(&target.id);
        h.publish_agent_archive(&target.id, &target.workspace_id, false);
    }
    let policy = h.policy.clone();
    let actor = principal.clone();
    let (mut agent, count) =
        h.db.call(move |db| {
            let current = db.agent_for_current_session(
                &target.provider,
                target
                    .session_id
                    .as_deref()
                    .context("missing saved session")?,
            )?;
            ensure!(
                current.id == target.id && !current.archived,
                "saved session changed"
            );
            let workspace = db.workspace(&current.workspace_id)?;
            ensure!(!workspace.archived, "workspace archived");
            authorize_resume(policy.as_ref(), &actor, &current)?;
            let count = agent_reload::projected_len(db, &current.id)?;
            let mut result = snapshot(&current, &workspace);
            result["persistence"] =
                json!({"provider":current.provider,"sessionId":current.session_id});
            Ok((result, count))
        })
        .await?;
    h.decorate(&mut agent).await;
    // Decoration may await the live runtime. Do not disclose a stale or newly denied selection.
    let policy = h.policy.clone();
    let actor = principal.clone();
    let id = agent["id"]
        .as_str()
        .context("invalid saved agent")?
        .to_owned();
    let handle = agent["persistence"].clone();
    h.db.call(move |db| {
        let current = db.agent(&id)?;
        ensure!(
            !current.archived
                && !db.workspace(&current.workspace_id)?.archived
                && handle["provider"] == current.provider
                && handle["sessionId"] == json!(current.session_id),
            "saved session changed"
        );
        authorize_resume(policy.as_ref(), &actor, &current)
    })
    .await?;
    Ok(json!({"status":"agent_resumed","agentId":agent["id"],"agent":agent,"timelineSize":count}))
}

pub(crate) fn check_cancel(
    policy: &dyn access::AccessPolicy,
    principal: &access::Principal,
    agent: &Agent,
) -> Result<()> {
    let target = scope(agent);
    for method in [CANCEL, "agent.get", "agent.stop"] {
        principal.check(policy, method, &target)?;
    }
    Ok(())
}

async fn authorize_cancel(h: &Host, principal: &access::Principal, id: &str) -> Result<()> {
    let policy = h.policy.clone();
    let actor = principal.clone();
    let id = id.to_owned();
    h.db.call(move |db| {
        let target = db.agent(&id)?;
        ensure!(
            !target.archived && !db.workspace(&target.workspace_id)?.archived,
            "inactive agent"
        );
        check_cancel(policy.as_ref(), &actor, &target)
    })
    .await
}

async fn cancel(h: &Host, principal: &access::Principal, id: &str) -> Result<()> {
    authorize_cancel(h, principal, id).await?;
    // Observe the turn before waiting for the dispatch lock so a delayed cancel
    // cannot interrupt a newer turn. The driver also takes dispatch to send.
    let Some(worker) = h.workers.lock().await.get(id).cloned() else {
        return Ok(());
    };
    let Some(observed) = worker.runtime.snapshot().await?.active_turn else {
        return Ok(());
    };
    if let Some((current, _dispatch)) = h.lock_worker(id).await
        && Arc::ptr_eq(&worker.dispatch, &current.dispatch)
        && current.runtime.snapshot().await?.active_turn == Some(observed)
    {
        h.hold_locked(id, Some((principal, CANCEL))).await?;
        current.stop_after_hold().await?;
    }
    Ok(())
}

fn activity(error: &str) -> Value {
    session_frame(
        "activity_log",
        json!({
            "id":pilsner_domain::id("log"),
            "timestamp":chrono::Utc::now().to_rfc3339(),
            "type":"error", "content":error
        }),
    )
}

pub(super) async fn resume_reply(h: &Host, actor: &access::Principal, request: &Value) -> Value {
    match resume(h, actor, request).await {
        Ok(mut payload) => {
            payload["requestId"] = request["requestId"].clone();
            session_frame("status", payload)
        }
        Err(_) if request["requestId"].is_string() => session_frame(
            "rpc_error",
            json!({
                "requestId":request["requestId"], "requestType":RESUME,
                "code":"agent_resume_failed", "error":RESUME_ERROR
            }),
        ),
        Err(_) => activity(RESUME_ERROR),
    }
}

pub(super) async fn cancel_reply(h: &Host, actor: &access::Principal, request: &Value) -> Value {
    let id = request["agentId"]
        .as_str()
        .filter(|id| selector(id))
        .unwrap_or_default();
    let result: Result<Value> = async {
        ensure!(
            !id.is_empty()
                && request
                    .get("requestId")
                    .is_none_or(|id| id.as_str().is_some_and(selector)),
            "invalid cancel request"
        );
        cancel(h, actor, id).await?;
        if request["requestId"].is_null() {
            return Ok(Value::Null);
        }
        let agent = timeline::snapshot_for(h, id.to_owned()).await?;
        authorize_cancel(h, actor, id).await?;
        Ok(agent)
    }
    .await;
    if request["requestId"].is_string() {
        let error = result.is_err().then_some(CANCEL_ERROR);
        session_frame(
            "cancel_agent_response",
            json!({
                "requestId":request["requestId"], "agentId":id,
                "agent":result.unwrap_or(Value::Null), "error":error
            }),
        )
    } else if result.is_err() {
        activity(CANCEL_ERROR)
    } else {
        Value::Null
    }
}
