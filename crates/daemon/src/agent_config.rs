//! Persist changes only between turns, after checking the effective launch.
use super::*;
use crate::access::Principal;
use std::sync::atomic::Ordering;

pub(super) fn choice(value: &Value) -> Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let option = value.as_str().context("provider choice must be text")?;
    ensure!(
        !option.is_empty()
            && option.trim() == option
            && option.len() <= 512
            && !option.chars().any(char::is_control),
        "invalid provider choice"
    );
    Ok(Some(option.into()))
}

impl Host {
    pub(super) async fn configure_agent(&self, actor: &Principal, args: &Value) -> Result<Value> {
        let id = dispatch::string(args, "agentId")?;
        let patch = match args["type"].as_str() {
            Some("set_agent_mode_request") => json!({"modeId":args["modeId"]}),
            Some("set_agent_model_request") => {
                json!({"modelId":args.get("modelId").context("missing model")?})
            }
            Some("set_agent_thinking_request") => {
                json!({"thinkingOptionId":args.get("thinkingOptionId").context("missing thinking option")?})
            }
            _ => args["config"].clone(),
        };
        let fields = patch
            .as_object()
            .context("expected a configuration patch")?;
        ensure!(
            !fields.is_empty()
                && fields
                    .keys()
                    .all(|k| matches!(k.as_str(), "modelId" | "modeId" | "thinkingOptionId")),
            "unsupported agent settings"
        );
        let worker = self.workers.lock().await.get(&id).cloned();
        let _guard = if let Some(w) = &worker {
            Some(w.dispatch.lock().await)
        } else {
            None
        };
        let aid = id.clone();
        let original = self.db.call(move |db| db.agent(&aid)).await?;
        ensure!(
            args.get("expectedProvider")
                .is_none_or(|expected| expected == &original.provider),
            "agent provider changed"
        );
        let mut next = original.clone();
        if let Some(value) = fields.get("modelId") {
            next.model = choice(value)?;
        }
        if let Some(value) = fields.get("modeId") {
            next.mode_id = Some(choice(value)?.context("missing mode ID")?);
        }
        if let Some(value) = fields.get("thinkingOptionId") {
            next.thinking_option_id = choice(value)?;
        }
        let launch = self.launch_spec(&next).await?;
        let scope = json!({"id":id, "workspaceId":next.workspace_id, "provider":next.provider,
            "model":launch.model, "modeId":next.mode_id, "thinkingOptionId":next.thinking_option_id});
        actor.check(self.policy.as_ref(), "agent.configure.effective", &scope)?;
        let updated = self
            .db
            .call(move |db| db.configure_agent(&original, &next))
            .await?;
        if let Some(worker) = &worker {
            worker.retired.store(true, Ordering::Release);
            worker.wake.notify_one();
            let mut all = self.workers.lock().await;
            if all
                .get(&id)
                .is_some_and(|w| Arc::ptr_eq(&worker.wake, &w.wake))
            {
                all.remove(&id);
            }
            drop(all);
            let _ = worker.runtime.shutdown().await;
        }
        let _ = self
            .events
            .send(json!({"agentId":id, "kind":"agent_configured"}));
        Ok(json!(updated))
    }
}
