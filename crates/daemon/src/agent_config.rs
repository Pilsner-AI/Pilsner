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
        self.apply_configuration(actor, args, None).await
    }

    pub(super) async fn configure_automation_agent(
        &self,
        actor: &Principal,
        id: &str,
        args: Value,
    ) -> Result<()> {
        let settings = args["settings"]
            .as_object()
            .context("expected agent settings")?;
        let mut config = json!({});
        for (key, value) in settings {
            let field = match key.as_str() {
                "modeId" | "thinkingOptionId" => key.as_str(),
                "model" => "modelId",
                "features" => "featureValues",
                _ => anyhow::bail!("unsupported agent setting"),
            };
            config[field] = value.clone();
        }
        let request = json!({"agentId":id,"config":config});
        actor.check(self.policy.as_ref(), "agent.configure", &request)?;
        self.apply_configuration(actor, &request, Some(args))
            .await?;
        Ok(())
    }

    async fn apply_configuration(
        &self,
        actor: &Principal,
        args: &Value,
        automation: Option<Value>,
    ) -> Result<Value> {
        let id = dispatch::string(args, "agentId")?;
        let patch = match args["type"].as_str() {
            Some("set_agent_mode_request") => json!({"modeId":args["modeId"]}),
            Some("set_agent_model_request") => {
                json!({"modelId":args.get("modelId").context("missing model")?})
            }
            Some("set_agent_thinking_request") => {
                json!({"thinkingOptionId":args.get("thinkingOptionId").context("missing thinking option")?})
            }
            Some("set_agent_feature_request") => {
                let key = dispatch::string(args, "featureId")?;
                json!({"options":{(key):args.get("value").context("missing feature value")?}})
            }
            _ => args["config"].clone(),
        };
        let fields = patch
            .as_object()
            .context("expected a configuration patch")?;
        ensure!(
            !fields.is_empty()
                && fields.keys().all(|k| matches!(
                    k.as_str(),
                    "modelId" | "modeId" | "thinkingOptionId" | "featureValues" | "options"
                )),
            "unsupported agent settings"
        );
        let worker = self.lock_worker(&id).await;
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
        for key in ["featureValues", "options"] {
            if let Some(value) = fields.get(key) {
                provider_options::apply(&mut next.provider_options, value)?;
            }
        }
        let mut revision = None;
        if let Some(caller) = automation.as_ref().and_then(|a| a.get("callerAgentId")) {
            let caller = caller
                .as_str()
                .filter(|v| !v.is_empty())
                .context("invalid agent caller")?;
            if caller.eq_ignore_ascii_case(&id) {
                ensure!(
                    original.provider_options.get("plan_mode") != Some(&Value::Bool(true))
                        || next.provider_options.get("plan_mode") == Some(&Value::Bool(true)),
                    "agent cannot leave its own planning mode"
                );
                if next.mode_id != original.mode_id {
                    let settings = self.config.read().await;
                    let profile = settings
                        .providers
                        .get(&original.provider)
                        .context("agent cannot change its own mode")?;
                    // A default may have changed since an existing worker or
                    // native session started. Its stored mode is authoritative.
                    let source = original.mode_id.as_ref().or_else(|| {
                        if worker.is_none() && original.session_id.is_none() {
                            profile.default_mode_id.as_ref()
                        } else {
                            None
                        }
                    });
                    let allowed = source
                        .and_then(|id| profile.agent_mode_transitions.get(id))
                        .zip(next.mode_id.as_ref())
                        .is_some_and(|(targets, target)| targets.contains(target));
                    ensure!(allowed, "agent cannot change its own mode");
                    revision = Some(settings.launch_revision.clone());
                }
            }
        }
        if revision.is_some() {
            let current = self.launch_spec(&original).await?;
            if let Some((worker, _)) = &worker {
                ensure!(
                    worker.scope() == agent_switch::scope(&original, &current),
                    "agent configuration changed; retry the mode change"
                );
            }
        }
        if next.provider_options != original.provider_options || next.model != original.model {
            self.validate_options(
                actor,
                &json!({"workspaceId":next.workspace_id}),
                &next.provider,
                next.model.as_deref(),
                &next.provider_options,
            )
            .await?;
        }
        let launch = self.launch_spec(&next).await?;
        // Pin the same settings for both launch checks and the database write.
        let pinned = if let Some(revision) = revision {
            let settings = self.config.read().await;
            ensure!(
                Arc::ptr_eq(&revision, &settings.launch_revision),
                "provider configuration changed; retry the mode change"
            );
            Some(settings)
        } else {
            None
        };
        let scope = agent_switch::scope(&next, &launch);
        actor.check(self.policy.as_ref(), "agent.configure.effective", &scope)?;
        let annotations = automation.filter(|a| {
            a.get("name").is_some()
                || a.get("labels")
                    .is_some_and(|v| !v.as_object().is_some_and(|m| m.is_empty()))
        });
        let updated = self
            .db
            .call(move |db| {
                db.configure_agent_with_annotations(&original, &next, annotations.as_ref())
            })
            .await?;
        drop(pinned);
        if let Some((worker, _)) = &worker {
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
