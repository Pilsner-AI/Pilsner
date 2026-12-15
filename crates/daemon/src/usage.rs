use super::*;
use pilsner_usage::AgentScope;

impl Host {
    pub(super) async fn usage_messages(&self, request: &Value) -> Result<Vec<Value>> {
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
        self.usage
            .wire(request, scope.as_ref())
            .await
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
