//! Curated MCP provider views backed by the host's catalog and draft controls.
use super::*;
use crate::{access::Principal, dispatch::discovery_context, provider_options};
use pilsner_catalog::{Entry, Status};

const DISCOVER: &str = "refresh_providers_snapshot_request";

fn get_text(value: &Value, max: usize) -> Result<&str> {
    value
        .as_str()
        .filter(|s| s.len() <= max && !s.contains('\0'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("invalid provider tool argument")
}

fn provider_summary(entry: &Entry) -> Value {
    let status = match entry.status {
        Status::Ready => "available",
        Status::Loading => "loading",
        Status::Error => "error",
        Status::Unavailable => "unavailable",
    };
    let mut result = json!({
        "id":entry.provider,"label":entry.label,
        "description":entry.description.as_deref().unwrap_or_default(),
        "enabled":entry.enabled,"status":status,"modes":entry.modes
    });
    // Probe errors can come from native providers. Publish stable diagnostic text.
    if entry.enabled && entry.error.is_some() {
        result["error"] = json!(if entry.requires_workspace() {
            "Select an active workspace to inspect this provider"
        } else if entry.status == Status::Unavailable {
            "Provider executable not found"
        } else {
            "Provider catalog refresh failed"
        });
    }
    result
}

impl Host {
    async fn inspect_provider_context(
        &self,
        args: &Value,
    ) -> Result<pilsner_catalog::DiscoveryContext> {
        let requested = args.get("cwd").map(|v| get_text(v, 4096)).transpose()?;
        let workspace = args
            .get("workspaceId")
            .map(|v| get_text(v, 256))
            .transpose()?;
        ensure!(
            requested.is_some() || workspace.is_some(),
            "cwd is required without a launch workspace"
        );
        let ctx = self.provider_context(args).await?;
        let cwd = &ctx.cwd;
        ensure!(
            cwd.is_absolute() && tokio::fs::metadata(cwd).await.is_ok_and(|m| m.is_dir()),
            "invalid provider directory"
        );
        if let (Some(_), Some(requested)) = (workspace, requested) {
            ensure!(
                cwd.as_path() == std::path::Path::new(requested),
                "cwd does not match the launch workspace"
            );
        }
        Ok(ctx)
    }

    pub(super) async fn provider_tool(
        &self,
        actor: &Principal,
        action: &str,
        args: &Value,
    ) -> Result<Value> {
        let args_obj = args
            .as_object()
            .context("expected provider tool arguments")?;
        let allowed = match action {
            "provider.tools.list" => &[][..],
            "provider.tools.models" => &["provider"][..],
            _ => &["provider", "cwd", "workspaceId", "settings"][..],
        };
        ensure!(
            args_obj.keys().all(|k| allowed.contains(&k.as_str())),
            "unknown provider tool argument"
        );
        let inspecting = action == "provider.tools.inspect";
        let ctx = if inspecting {
            self.inspect_provider_context(args).await?
        } else {
            discovery_context(self.home.clone())
        };
        let settings = self.config.read().await;
        let catalog = settings.catalog.clone();
        if action == "provider.tools.list" {
            // Warm explicitly configured profiles only. The status of other
            // profiles can be reported from the cache without starting them.
            let candidates = settings
                .providers
                .iter()
                .filter(|(_, config)| config.probe && !config.disabled)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            drop(settings);
            let selected = candidates
                .into_iter()
                .filter(|id| {
                    actor
                        .check(
                            self.policy.as_ref(),
                            DISCOVER,
                            &json!({
                                "provider":id,"cwd":ctx.cwd
                            }),
                        )
                        .is_ok()
                })
                .collect::<Vec<_>>();
            let snapshot = if selected.is_empty() {
                tokio::task::spawn_blocking(move || catalog.snapshot(&ctx, "provider.tools.list"))
                    .await?
            } else {
                catalog
                    .refresh_selected(&ctx, action, Some(&selected))
                    .await
            };
            actor.check(self.policy.as_ref(), action, args)?;
            return Ok(json!({
                "providers":snapshot.entries.iter().map(provider_summary).collect::<Vec<_>>()
            }));
        }
        drop(settings);
        let requested = get_text(&args["provider"], if inspecting { 609 } else { 96 })?;
        let (id, suffix) = if inspecting {
            requested
                .split_once('/')
                .map_or((requested, None), |(id, model)| {
                    (id.trim(), Some(model.trim()))
                })
        } else {
            (requested, None)
        };
        ensure!(
            !id.is_empty()
                && id.len() <= 96
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "invalid provider ID"
        );
        ensure!(
            suffix.is_none_or(|s| !s.is_empty() && s.len() <= 512),
            "invalid provider model"
        );
        let draft = &args["settings"];
        if let Some(draft) = args.get("settings") {
            let object = draft.as_object().context("expected draft settings")?;
            for (key, value) in object {
                match key.as_str() {
                    "model" | "modeId" | "thinkingOptionId" => {
                        get_text(value, 512)?;
                    }
                    "features" => {
                        ensure!(value.is_object(), "expected draft feature values");
                    }
                    _ => anyhow::bail!("unknown draft setting"),
                }
            }
        }
        let mut options = provider_options::Options::new();
        if let Some(features) = draft.get("features") {
            provider_options::apply(&mut options, features)?;
        }
        let model = draft
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .or(suffix);
        let scope =
            json!({"provider":id,"cwd":ctx.cwd,"workspaceId":args["workspaceId"],"model":model});
        actor.check(self.policy.as_ref(), action, &scope)?;
        actor.check(self.policy.as_ref(), DISCOVER, &scope)?;
        let snapshot = catalog
            .refresh_selected(&ctx, action, Some(&[id.to_owned()]))
            .await;
        actor.check(self.policy.as_ref(), DISCOVER, &scope)?;
        actor.check(self.policy.as_ref(), action, &scope)?;
        let entry = snapshot
            .entries
            .iter()
            .find(|p| p.provider == id)
            .context("provider is not configured")?;
        ensure!(entry.enabled, "provider is disabled");
        ensure!(entry.status == Status::Ready, "provider is unavailable");
        if !inspecting {
            return Ok(json!({"provider":id,"models":entry.models}));
        }

        let available = catalog.cached_controls(id, &ctx, model);
        provider_options::validate(&options, &available)?;
        let features = provider_options::fields(&available, &json!(options));
        let summary = provider_summary(entry);
        Ok(json!({
            "provider":id,"label":summary["label"],"description":summary["description"],
            "enabled":summary["enabled"],"status":summary["status"],"modes":summary["modes"],
            "selectedModel":model,"features":features["features"]
        }))
    }
}
