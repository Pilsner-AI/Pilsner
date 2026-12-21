//! Live, process-bound approvals. A provider's proposed command never enters the timeline.
use super::*;
use pilsner_runtime::{
    PermissionChoice, PermissionDecision, PermissionEvent, PermissionId, PermissionRequest,
};

#[derive(Default, Clone)]
pub(super) struct Pending(Arc<std::sync::Mutex<HashMap<PermissionId, PermissionRequest>>>);
impl Pending {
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
    async fn deliver_decision(&self, id: PermissionId, decision: PermissionDecision) -> Result<()> {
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

pub(super) fn request_payload(request: &PermissionRequest, provider: &str) -> Value {
    let actions=request.choices.iter().map(|choice|match choice {
        PermissionChoice::AllowOnce=>json!({"id":"allow_once","label":"Allow once","behavior":"allow","variant":"primary"}),
        PermissionChoice::Deny=>json!({"id":"deny","label":"Deny","behavior":"deny"}),
        PermissionChoice::Cancel=>json!({"id":"cancel","label":"Cancel","behavior":"deny"}),
    }).collect::<Vec<_>>();
    let mut payload = json!({"id":request.id,"provider":provider,"kind":"tool","name":request.kind,"title":request.title,"actions":actions});
    if let Some(detail) = &request.detail {
        payload["description"] = json!(detail);
    }
    if request.accepts_input {
        payload["acceptsInput"] = json!(true);
    }
    if request.accepts_message {
        payload["acceptsMessage"] = json!(true);
    }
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
        (Some("allow"), None | Some("allow_once")) => PermissionChoice::AllowOnce,
        (Some("deny"), Some("cancel")) => PermissionChoice::Cancel,
        (Some("deny"), None | Some("deny")) if reply["interrupt"] == true => {
            PermissionChoice::Cancel
        }
        (Some("deny"), None | Some("deny")) => PermissionChoice::Deny,
        _ => anyhow::bail!("unsupported permission response"),
    };
    Ok(PermissionDecision::new(
        choice,
        reply.get("updatedInput").cloned(),
        reply["message"].as_str().map(str::to_owned),
    )?)
}

pub(super) fn frame(agent: &str, provider: &str, event: &Value) -> Result<Value> {
    let (kind, payload) = match serde_json::from_value(event.clone())? {
        PermissionEvent::Requested { request } => (
            "agent_permission_request",
            json!({"agentId":agent,"request":request_payload(&request,provider)}),
        ),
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
        if let Some(summary) = self.background.summary(id) {
            snapshot["backgroundWork"] = summary;
        }
        if let (Some(provider), Some(cwd)) =
            (snapshot["provider"].as_str(), snapshot["cwd"].as_str())
        {
            let context = crate::dispatch::workspace_context(cwd.into());
            let catalog = self.config.read().await.catalog.clone();
            let modes = catalog.cached_modes(provider, &context);
            let controls = catalog.cached_controls(provider, &context, snapshot["model"].as_str());
            let mut projected = provider_options::fields(&controls, &snapshot["options"]);
            snapshot["controls"] = projected["controls"].take();
            snapshot["features"] = projected["features"].take();
            snapshot["capabilities"]["supportsDynamicModes"] = json!(!modes.is_empty());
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
