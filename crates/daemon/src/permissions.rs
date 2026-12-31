//! Live, process-bound approvals. A provider's proposed command never enters the timeline.
use super::*;
use pilsner_runtime::{
    PermissionChoice, PermissionDecision, PermissionEvent, PermissionId, PermissionRequest,
};

use pilsner_domain::tool_policy::{Decision, ToolPolicy, ToolRef};
use pilsner_providers::PermissionTool;

fn owner(h: &Host, actor: &access::Principal) -> bool {
    actor.origin == access::Origin::Local
        && actor.session.is_none()
        && !h.remote_listener
        && h.listen.ip().is_loopback()
        && !*h.stop.borrow()
        && actor
            .check(h.policy.as_ref(), "connect", &Value::Null)
            .is_ok()
}

fn authorized(h: &Host, actor: &access::Principal, binding: &Value) -> bool {
    owner(h, actor)
        && [
            "agent.toolPolicy",
            "permission.resolve",
            "agent_permission_response",
        ]
        .into_iter()
        .all(|method| actor.check(h.policy.as_ref(), method, binding).is_ok())
}

pub(super) fn supports_policy(h: &Host, actor: &access::Principal) -> bool {
    authorized(h, actor, &Value::Null)
}

pub(super) fn creation_policy(
    h: &Host,
    actor: &access::Principal,
    value: &Value,
) -> Result<ToolPolicy> {
    ensure!(
        supports_policy(h, actor),
        "tool policies require local owner approval authority"
    );
    serde_json::from_value(value.clone()).map_err(|_| anyhow::anyhow!("invalid tool policy"))
}

// The active turn, not the original creator or the socket that woke an idle
// worker, determines whether a stored grant can answer an approval.
#[derive(Clone, Default)]
pub(super) struct TurnAuthority(Arc<std::sync::Mutex<Option<access::Principal>>>);

pub(super) struct TurnGuard(TurnAuthority);

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.0.clear();
    }
}

impl TurnAuthority {
    pub(super) fn bind(&self, actor: &access::Principal) -> TurnGuard {
        *self.0.lock().unwrap() = Some(actor.clone());
        TurnGuard(self.clone())
    }

    fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }

    pub(super) fn automatic(
        &self,
        host: &Host,
        policy: &ToolPolicy,
        agent: &str,
        workspace: &str,
        provider: &str,
        request: &PermissionRequest,
    ) -> Option<PermissionDecision> {
        if request.kind == pilsner_runtime::PermissionKind::Plan {
            return None;
        }
        // A question may name the originating tool. That does not authorize
        // answering on the user's behalf; only the unmatched policy applies.
        let tool = request
            .tool()
            .filter(|_| request.questions.is_none())
            .map(|tool| match tool {
                PermissionTool::Native(name) => ToolRef::Tool { name: name.clone() },
                PermissionTool::Mcp { server, tool } => ToolRef::Mcp {
                    server: server.clone(),
                    tool: tool.clone(),
                },
            });
        let decision = match policy.decide(tool.as_ref()) {
            Decision::Ask => return None,
            Decision::Deny { message } => {
                let message = request.accepts_message.then(|| message.to_owned());
                PermissionDecision::new(PermissionChoice::Deny, None, message)
                    .unwrap_or_else(|_| PermissionChoice::Deny.into())
            }
            Decision::Allow => {
                let actor = self.0.lock().unwrap().clone();
                let binding = json!({"agentId":agent,"id":agent,"workspaceId":workspace,"provider":provider,
                    "requestId":request.id,"choice":PermissionChoice::AllowOnce});
                if request.choices.contains(&PermissionChoice::AllowOnce)
                    && actor.is_some_and(|actor| authorized(host, &actor, &binding))
                {
                    PermissionChoice::AllowOnce.into()
                } else {
                    PermissionChoice::Deny.into()
                }
            }
        };
        Some(decision)
    }
}

#[derive(Clone)]
pub(super) struct Pending(
    Arc<std::sync::Mutex<HashMap<PermissionId, PermissionRequest>>>,
    watch::Sender<Option<PermissionId>>,
);

impl Default for Pending {
    fn default() -> Self {
        Self(Default::default(), watch::channel(None).0)
    }
}
impl Pending {
    pub fn begin_review(&self, id: PermissionId) {
        self.1.send_replace(Some(id));
    }

    pub fn finish_review(&self, id: PermissionId) {
        self.1.send_if_modified(|current| {
            if *current != Some(id) {
                return false;
            }
            *current = None;
            true
        });
    }

    pub async fn wait_for_review_history(&self) {
        let _ = self.1.subscribe().wait_for(Option::is_none).await;
    }

    pub fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub fn list(&self) -> Vec<PermissionRequest> {
        self.0.lock().unwrap().values().cloned().collect()
    }
    pub fn update(&self, event: &PermissionEvent) {
        let mut map = self.0.lock().unwrap();
        match event {
            PermissionEvent::Requested { request } => {
                map.insert(request.id, request.clone());
            }
            PermissionEvent::Resolved { resolution } => {
                map.remove(&resolution.id);
            }
        }
    }
}

impl execution::Worker {
    pub(super) async fn deliver_decision(
        &self,
        id: PermissionId,
        decision: PermissionDecision,
    ) -> Result<()> {
        self.runtime.resolve_permission(id, decision).await?;
        // The resolution event still records and broadcasts the outcome. Its database
        // write can lag behind the provider acknowledgement, even on a local host.
        self.pending.0.lock().unwrap().remove(&id);
        Ok(())
    }
}

/// Persist only activity metadata. The live request and response may carry private data.
pub(super) fn log_activity(event: &PermissionEvent) -> (&'static str, Value) {
    match event {
        PermissionEvent::Requested { request } => (
            "permission_requested",
            json!({"requestId":request.id,"kind":request.kind}),
        ),
        PermissionEvent::Resolved { resolution } => (
            "permission_resolved",
            json!({"requestId":resolution.id,"choice":resolution.choice,"reason":resolution.reason}),
        ),
    }
}

fn public_question(request: &PermissionRequest) -> bool {
    matches!(
        request.questions,
        Some(pilsner_runtime::PermissionQuestions::Public(_))
    )
}

/// Project snapshots only after directory cursors and shared state are computed.
/// Provider titles and descriptions can contain arguments or private paths.
pub(super) fn hide_live_requests(frame: &mut Value) {
    fn redact(value: &mut Value) {
        if let Some(requests) = value
            .get_mut("pendingPermissions")
            .and_then(Value::as_array_mut)
        {
            requests.clear();
        }
    }
    let Some(payload) = frame.get_mut("message").and_then(|m| m.get_mut("payload")) else {
        return;
    };
    for path in [
        "/agent",
        "/final",
        "/creation/agent",
        "/snapshot/agent",
        "/result/snapshot",
    ] {
        if let Some(agent) = payload.pointer_mut(path) {
            redact(agent);
        }
    }
    if let Some(rows) = payload.get_mut("agents").and_then(Value::as_array_mut) {
        rows.iter_mut().for_each(redact);
    }
    if let Some(rows) = payload.get_mut("entries").and_then(Value::as_array_mut) {
        for row in rows {
            if let Some(agent) = row.get_mut("agent") {
                redact(agent);
            }
        }
    }
}

pub(super) fn broadcast_event(agent: &str, event: &PermissionEvent) -> Value {
    let mut frame = json!({"agentId":agent,"permission":event});
    if let PermissionEvent::Requested { request } = event {
        if public_question(request) {
            frame["permission"]["pilsnerQuestion"] = json!(true);
        }
        if let Some(plan) = request.plan_text() {
            frame["permission"]["planText"] = json!(plan);
        }
    }
    frame
}

pub(super) fn request_payload(request: &PermissionRequest, provider: &str) -> Value {
    let plan = request.kind == pilsner_runtime::PermissionKind::Plan;
    let actions = request.choices.iter().filter_map(|choice| match (plan, choice) {
        (true, PermissionChoice::AllowOnce) => Some(json!({"id":"implement","label":"Implement","behavior":"allow","variant":"primary","intent":"implement"})),
        (true, PermissionChoice::Deny) => Some(json!({"id":"dismiss","label":"Dismiss","behavior":"deny","variant":"secondary","intent":"dismiss"})),
        (true, PermissionChoice::Cancel) => None,
        (false, PermissionChoice::AllowOnce) => Some(json!({"id":"allow_once","label":"Allow once","behavior":"allow","variant":"primary"})),
        (false, PermissionChoice::Deny) => Some(json!({"id":"deny","label":"Deny","behavior":"deny"})),
        (false, PermissionChoice::Cancel) => Some(json!({"id":"cancel","label":"Cancel","behavior":"deny"})),
    }).collect::<Vec<_>>();
    let kind = if plan { "plan" } else { "tool" };
    let mut payload = json!({"id":request.id,"provider":provider,"kind":kind,"name":request.kind,"title":request.title,"actions":actions});
    if plan
        && request.provider == pilsner_providers::Provider::Mock
        && let Some(text) = request.plan_text()
    {
        payload["metadata"]["planText"] = json!(text);
    }
    if let Some(detail) = &request.detail {
        payload["description"] = json!(detail);
    }
    if request.accepts_input {
        payload["acceptsInput"] = json!(true);
    }
    if public_question(request) {
        payload["metadata"] = json!({"pilsnerQuestion":true});
    }
    // Omission means a legacy peer; decision-only adapters explicitly opt out.
    payload["acceptsMessage"] = json!(request.accepts_message);
    payload
}
pub(super) fn response(m: &Value) -> Result<PermissionDecision> {
    let reply = &m["response"];
    let fields = reply.as_object().context("invalid permission response")?;
    ensure!(
        fields.iter().all(
            |(key, value)| match (reply["behavior"].as_str(), key.as_str()) {
                (Some("allow" | "deny"), "behavior" | "selectedActionId") => value.is_string(),
                (Some("allow"), "updatedInput") => value.is_object(),
                (Some("deny"), "message") => value.is_string(),
                (Some("deny"), "interrupt") => value.is_boolean(),
                _ => false,
            }
        ),
        "unsupported permission response fields"
    );
    let selected = reply["selectedActionId"].as_str();
    ensure!(
        reply
            .get("interrupt")
            .is_none_or(|v| v.is_boolean() && reply["behavior"] == "deny"),
        "only a denial can interrupt a turn"
    );
    let choice = match (reply["behavior"].as_str(), selected) {
        (Some("allow"), None | Some("allow_once" | "implement")) => PermissionChoice::AllowOnce,
        (Some("deny"), Some("cancel")) => PermissionChoice::Cancel,
        (Some("deny"), None | Some("deny" | "dismiss")) if reply["interrupt"] == true => {
            PermissionChoice::Cancel
        }
        (Some("deny"), None | Some("deny" | "dismiss")) => PermissionChoice::Deny,
        _ => anyhow::bail!("unsupported permission response"),
    };
    Ok(PermissionDecision::new(
        choice,
        reply.get("updatedInput").cloned(),
        reply["message"].as_str().map(str::to_owned),
    )?)
}

pub(super) fn frame(
    agent: &str,
    provider: &str,
    event: &Value,
    reveal_plan: bool,
) -> Result<Value> {
    let (kind, payload) = match serde_json::from_value(event.clone())? {
        PermissionEvent::Requested { request } => {
            let mut projected = request_payload(&request, provider);
            if (reveal_plan || request.provider == pilsner_providers::Provider::Mock)
                && let Some(plan) = event["planText"].as_str()
            {
                projected["metadata"]["planText"] = json!(plan);
            }
            if event["pilsnerQuestion"] == true {
                projected["metadata"] = json!({"pilsnerQuestion":true});
            }
            (
                "agent_permission_request",
                json!({"agentId":agent,"request":projected}),
            )
        }
        PermissionEvent::Resolved { resolution } => {
            let mut result = match resolution.choice {
                PermissionChoice::AllowOnce => {
                    json!({"behavior":"allow","selectedActionId":"allow_once"})
                }
                PermissionChoice::Deny => json!({"behavior":"deny","selectedActionId":"deny"}),
                PermissionChoice::Cancel => {
                    json!({"behavior":"deny","selectedActionId":"cancel","interrupt":true})
                }
            };
            if let Some(message) = resolution.message {
                result["message"] = json!(message);
            }
            (
                "agent_permission_resolved",
                json!({"agentId":agent,"requestId":resolution.id,"resolution":result}),
            )
        }
    };
    Ok(json!({"type":"session","message":{"type":kind,"payload":payload}}))
}

impl Host {
    pub(super) async fn decorate(&self, snapshot: &mut Value) {
        let Some(id) = snapshot["id"].as_str() else {
            return;
        };
        let pending = self.pending_permissions(id).await;
        let mut waiting = self.completion.waiting_on(id) as u64;
        let usage_key = snapshot["provider"].as_str().map(|provider| {
            self.usage_scopes
                .key(id, provider, snapshot["model"].as_str())
        });
        if let Some(summary) = self.background.summary(id) {
            waiting += summary["runningCount"]
                .as_u64()
                .or_else(|| summary["count"].as_u64())
                .unwrap_or_default();
            snapshot["backgroundWork"] = summary;
        }
        if let Some(key) = usage_key {
            snapshot["usageScopeKey"] = Value::String(key);
        }
        snapshot["waitingOn"] = json!(waiting);
        if let (Some(provider), Some(cwd)) =
            (snapshot["provider"].as_str(), snapshot["cwd"].as_str())
        {
            let context = crate::dispatch::workspace_context(cwd.into());
            let catalog = self.config.read().await.catalog.clone();
            let modes = catalog.cached_modes(provider, &context);
            let controls = catalog.cached_controls(provider, &context, snapshot["model"].as_str());
            let mock_rewind = !snapshot["archivedAt"].is_string()
                && catalog.enabled_adapter(provider) == Some(pilsner_catalog::Adapter::Mock);
            let opencode_rewind = provider == "opencode"
                && !self.remote_listener
                && !snapshot["archivedAt"].is_string()
                && catalog.enabled_adapter(provider) == Some(pilsner_catalog::Adapter::Opencode);
            let pi_rewind = provider == "pi"
                && !self.remote_listener
                && !snapshot["archivedAt"].is_string()
                && catalog.enabled_adapter(provider) == Some(pilsner_catalog::Adapter::Pi);
            let claude_rewind = provider == "claude"
                && !self.remote_listener
                && !snapshot["archivedAt"].is_string()
                && catalog.enabled_adapter(provider) == Some(pilsner_catalog::Adapter::Claude);
            let mut projected = provider_options::fields(&controls, &snapshot["options"]);
            snapshot["controls"] = projected["controls"].take();
            snapshot["features"] = projected["features"].take();
            snapshot["capabilities"]["supportsDynamicModes"] = json!(!modes.is_empty());
            if mock_rewind {
                snapshot["capabilities"]["supportsRewindConversation"] = json!(true);
                snapshot["capabilities"]["supportsRewindFiles"] = json!(true);
                snapshot["capabilities"]["supportsRewindBoth"] = json!(true);
            }
            if opencode_rewind {
                snapshot["capabilities"]["supportsRewindBoth"] = json!(true);
            }
            if pi_rewind {
                snapshot["capabilities"]["supportsRewindConversation"] = json!(true);
            }
            if claude_rewind {
                snapshot["capabilities"]["supportsRewindConversation"] = json!(true);
                snapshot["capabilities"]["supportsRewindBoth"] = json!(true);
            }
            snapshot["availableModes"] = json!(modes);
        }
        if !pending.is_empty() {
            let provider = snapshot["provider"].as_str().unwrap_or_default();
            snapshot["pendingPermissions"] = json!(
                pending
                    .iter()
                    .map(|p| request_payload(p, provider))
                    .collect::<Vec<_>>()
            );
            snapshot["requiresAttention"] = json!(true);
            snapshot["attentionReason"] = json!("permission");
            snapshot["attentionTimestamp"] = Value::Null;
        }
    }

    pub(super) fn may_dismiss_plan(&self, actor: &access::Principal, binding: &Value) -> bool {
        authorized(self, actor, binding)
    }

    pub(super) fn plan_visible_to(&self, actor: &access::Principal, id: &str) -> bool {
        authorized(self, actor, &json!({"agentId":id,"id":id}))
    }

    pub(super) async fn reveal_pending_plans(
        &self,
        actor: &access::Principal,
        snapshot: &mut Value,
    ) {
        let Some(id) = snapshot["id"].as_str() else {
            return;
        };
        if !self.plan_visible_to(actor, id) {
            return;
        }
        let pending = self.pending_permissions(id).await;
        if let Some(projected) = snapshot["pendingPermissions"].as_array_mut() {
            for item in projected {
                if let Some(text) = pending.iter().find_map(|request| {
                    (item["id"] == json!(request.id))
                        .then_some(request.plan_text())
                        .flatten()
                }) {
                    item["metadata"]["planText"] = json!(text);
                }
            }
        }
    }

    pub(super) async fn pending_permissions(&self, id: &str) -> Vec<PermissionRequest> {
        self.workers
            .lock()
            .await
            .get(id)
            .map(|w| w.pending.list())
            .unwrap_or_default()
    }
    pub(super) async fn resolve(
        &self,
        agent: &str,
        id: PermissionId,
        decision: PermissionDecision,
    ) -> Result<()> {
        let choice = decision.choice();
        let worker = self
            .workers
            .lock()
            .await
            .get(agent)
            .cloned()
            .context("no active provider")?;
        ensure!(
            worker
                .pending
                .list()
                .iter()
                .any(|p| p.id == id && p.choices.contains(&choice)),
            "permission expired or choice unavailable"
        );
        worker.deliver_decision(id, decision).await
    }

    pub(super) async fn interrupt_permission(
        &self,
        actor: &access::Principal,
        agent: &str,
        request: PermissionId,
        decision: PermissionDecision,
    ) -> Result<()> {
        ensure!(
            decision.choice() == PermissionChoice::Cancel,
            "invalid interrupt decision"
        );
        // A late reply must never stop a subsequent turn. The provider owns
        // request validity; hold dispatch from settlement through cancellation.
        let (worker, _dispatch) = self
            .lock_worker(agent)
            .await
            .context("no active provider")?;
        let target = agent.to_owned();
        let scope = self
            .db
            .call(move |db| {
                let record = db.agent(&target)?;
                Ok(json!({"id":record.id,"agentId":record.id,"workspaceId":record.workspace_id}))
            })
            .await?;
        actor.check(self.policy.as_ref(), "agent.stop", &scope)?;
        worker.deliver_decision(request, decision).await?;
        // Some providers finish on the native cancellation reply itself.
        // The queue must be held in either case.
        self.hold_locked(agent, None).await?;
        match worker.stop_after_hold().await {
            Ok(_)
            | Err(pilsner_runtime::RuntimeError::Provider(
                pilsner_providers::ProviderError::Closed,
            )) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}
