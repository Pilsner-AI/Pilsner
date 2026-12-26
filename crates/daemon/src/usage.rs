use super::*;
use pilsner_providers::{Provider, ProviderUsage};
use pilsner_usage::AgentScope;

/// The app displays the latest sample, never the sum of cumulative reports.
pub(super) fn agent_usage(sample: &ProviderUsage) -> Option<Value> {
    let tokens = match sample.provider {
        Provider::Claude | Provider::Muse => sample.total.as_ref(),
        _ => sample.last.as_ref(),
    };
    let mut fields = json!({
        "inputTokens": tokens.and_then(|t| t.input_tokens),
        "cachedInputTokens": tokens.and_then(|t| t.cached_input_tokens),
        "outputTokens": tokens.and_then(|t| t.output_tokens),
        "contextWindowUsedTokens": sample.context_window_used_tokens,
        "contextWindowMaxTokens": sample.context_window_max_tokens,
        "totalCostUsd": sample.total_cost_usd,
    });
    let object = fields.as_object_mut()?;
    object.retain(|_, value| !value.is_null());
    (!object.is_empty()).then_some(fields)
}

impl Host {
    // A toggle drops cached reports and cancels pending reads, including profile lookups.
    pub(super) fn replace_usage_service(&self, enabled: bool) {
        self.usage
            .send_replace(Arc::new(pilsner_usage::UsageService::new(
                &self.home, enabled,
            )));
    }

    pub(super) async fn usage_messages(&self, request: &Value) -> Result<Vec<Value>> {
        let mut updates = self.usage.subscribe();
        let service = updates.borrow_and_update().clone();
        let scope = if let Some(id) = request["agentId"].as_str() {
            let id = id.to_owned();
            self.db
                .call(move |db| {
                    let Ok(a) = db.agent(&id) else {
                        return Ok(None);
                    };
                    if a.archived || db.workspace(&a.workspace_id)?.archived {
                        return Ok(None);
                    }
                    Ok(Some(AgentScope {
                        id: a.id,
                        provider: a.provider,
                    }))
                })
                .await?
        } else {
            None
        };
        tokio::select! {
            biased;
            _ = updates.changed() => {
                // Never retry against a newly enabled service without a fresh request.
                pilsner_usage::UsageService::new(&self.home, false).wire(request, None).await
            }
            frames = service.wire(request, scope.as_ref()) => frames,
        }
        .context("invalid usage request")
    }

    pub(super) async fn usage_reports(&self, mut args: Value) -> Result<Value> {
        ensure!(args.is_object(), "usage parameters must be an object");
        args["type"] = json!("usage.list_reports.request");
        args["requestId"] = json!(pilsner_domain::id("usage"));
        let mut reports = Vec::new();
        for mut frame in self.usage_messages(&args).await? {
            if let Some(error) = frame["payload"]["error"].as_str() {
                anyhow::bail!("{error}");
            }
            if frame["type"] == "usage.list_reports.update" {
                reports.push(frame["payload"]["report"].take());
            }
        }
        Ok(json!({"reports":reports}))
    }
}
