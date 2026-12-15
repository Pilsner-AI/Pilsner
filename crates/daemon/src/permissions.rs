//! Live, process-bound approvals. A provider's proposed command never enters the timeline.
use super::*;
use pilsner_runtime::{PermissionChoice, PermissionEvent, PermissionId, PermissionRequest};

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
    payload
}
pub(super) fn response(m: &Value) -> Result<PermissionChoice> {
    let reply = &m["response"];
    ensure!(
        reply.get("updatedInput").is_none() && reply.get("updatedPermissions").is_none(),
        "permission changes are not supported"
    );
    let selected = reply["selectedActionId"].as_str();
    match (reply["behavior"].as_str(), selected) {
        (Some("allow"), None | Some("allow_once")) => Ok(PermissionChoice::AllowOnce),
        (Some("deny"), Some("cancel")) => Ok(PermissionChoice::Cancel),
        (Some("deny"), None | Some("deny")) => Ok(if reply["interrupt"] == true {
            PermissionChoice::Cancel
        } else {
            PermissionChoice::Deny
        }),
        _ => anyhow::bail!("unsupported permission response"),
    }
}

pub(super) fn frame(agent: &str, provider: &str, event: &Value) -> Result<Value> {
    let (kind, payload) = match serde_json::from_value(event.clone())? {
        PermissionEvent::Requested { request } => (
            "agent_permission_request",
            json!({"agentId":agent,"request":request_payload(&request,provider)}),
        ),
        PermissionEvent::Resolved { resolution } => (
            "agent_permission_resolved",
            json!({"agentId":agent,"requestId":resolution.id,"resolution":match resolution.choice {
                PermissionChoice::AllowOnce=>json!({"behavior":"allow","selectedActionId":"allow_once"}),
                PermissionChoice::Deny=>json!({"behavior":"deny","selectedActionId":"deny"}),
                PermissionChoice::Cancel=>json!({"behavior":"deny","selectedActionId":"cancel","interrupt":true}),
            }}),
        ),
    };
    Ok(json!({"type":"session","message":{"type":kind,"payload":payload}}))
}

impl Host {
    pub(super) async fn decorate(&self, snapshot: &mut Value) {
        let Some(id) = snapshot["id"].as_str() else {
            return;
        };
        let pending = self.pending_permissions(id).await;
        if let (Some(provider), Some(cwd)) =
            (snapshot["provider"].as_str(), snapshot["cwd"].as_str())
        {
            let context = crate::dispatch::discovery_context(cwd.into());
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
        choice: PermissionChoice,
    ) -> Result<()> {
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
        worker.runtime.resolve_permission(id, choice).await?;
        Ok(())
    }
}
