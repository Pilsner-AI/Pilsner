//! Only native, advertised controls enter a launch. Arbitrary provider config never does.
use super::*;
use crate::{
    access::{Origin, Principal},
    dispatch::{discovery_context, string, workspace_context},
};
use pilsner_catalog::{Catalog, CodexControls, DiscoveryContext};
use std::collections::BTreeMap;

pub(super) type Options = BTreeMap<String, Value>;

pub(super) fn apply(options: &mut Options, patch: &Value) -> Result<()> {
    let values = patch.as_object().context("expected provider options")?;
    for (key, value) in values {
        match key.as_str() {
            "plan_mode" => ensure!(
                value.is_null() || value.is_boolean(),
                "plan_mode must be a boolean"
            ),
            "service_tier" => ensure!(
                value.is_null()
                    || value.as_str().is_some_and(|s| !s.is_empty()
                        && s.len() <= 128
                        && s.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))),
                "invalid service tier"
            ),
            _ if pilsner_domain::native_approval::adapter(key).is_some() => {}
            _ => anyhow::bail!("unsupported provider option"),
        }
        if value.is_null() {
            options.remove(key);
        } else {
            options.insert(key.clone(), value.clone());
        }
    }
    pilsner_domain::native_approval::select(&*options).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(())
}

pub(super) fn from_draft(args: &Value) -> Result<Options> {
    let mut options = Options::new();
    for key in ["featureValues", "providerOptions"] {
        if let Some(patch) = args.get(key).filter(|v| !v.is_null()) {
            apply(&mut options, patch)?;
        }
    }
    Ok(options)
}

pub(super) fn mock_from_draft(args: &Value) -> Result<Options> {
    let mut options = Options::new();
    for field in ["featureValues", "providerOptions"] {
        if let Some(value) = args.get(field).filter(|value| !value.is_null()) {
            for (key, feature) in value.as_object().context("expected mock fixture options")? {
                ensure!(
                    pilsner_providers::MockFixture::supports_key(key),
                    "unsupported mock fixture option"
                );
                if feature.is_null() {
                    options.remove(key);
                } else {
                    options.insert(key.clone(), feature.clone());
                }
            }
        }
    }
    pilsner_providers::MockFixture::parse(&options)?;
    Ok(options)
}

pub(super) fn approval_adapter(
    adapter: Option<pilsner_catalog::Adapter>,
) -> Option<pilsner_domain::native_approval::Adapter> {
    use pilsner_domain::native_approval::Adapter;
    match adapter {
        Some(pilsner_catalog::Adapter::Codex) => Some(Adapter::Codex),
        Some(pilsner_catalog::Adapter::Claude) => Some(Adapter::Claude),
        Some(pilsner_catalog::Adapter::Opencode) => Some(Adapter::Opencode),
        _ => None,
    }
}

pub(super) fn validate(options: &Options, available: &CodexControls) -> Result<()> {
    if options.contains_key("plan_mode") {
        ensure!(
            available.plan,
            "Codex plan mode is unavailable for this model"
        );
    }
    if let Some(tier) = options.get("service_tier") {
        ensure!(
            !available.tiers.is_empty()
                && (tier == "default" || available.tiers.iter().any(|t| t.id == *tier)),
            "service tier unavailable for this model"
        );
    }
    Ok(())
}

pub(super) fn fields(available: &CodexControls, options: &Value) -> Value {
    let mut controls = vec![];
    let mut features = vec![];
    if !available.tiers.is_empty() {
        let mut choices = vec![json!({"value":"default","label":"Normal"})];
        let mut legacy = vec![json!({"id":"default","label":"Normal","isDefault":true})];
        for tier in &available.tiers {
            choices.push(json!({"value":tier.id,"label":tier.name,"description":tier.description}));
            legacy.push(json!({"id":tier.id,"label":tier.name,"description":tier.description}));
        }
        let current = options["service_tier"].as_str().unwrap_or("default");
        let description = "Choose processing speed. Faster tiers increase usage.";
        controls.push(json!({"type":"select","key":"service_tier","label":"Speed","icon":"zap","desktopTrigger":"icon","description":description,"defaultValue":"default","choices":choices}));
        features.push(json!({"type":"select","id":"service_tier","label":"Speed","icon":"zap","desktopTrigger":"icon","description":description,"value":current,"options":legacy}));
    }
    if available.plan {
        let description = "Use Codex planning mode for this conversation.";
        controls.push(json!({"type":"toggle","key":"plan_mode","label":"Plan","description":description,"icon":"list-todo"}));
        features.push(json!({"type":"toggle","id":"plan_mode","label":"Plan","description":description,"icon":"list-todo","value":options["plan_mode"]==true}));
    }
    json!({"controls":controls,"features":features,"options":options})
}

async fn discover(
    catalog: &Catalog,
    provider: &str,
    context: &DiscoveryContext,
    model: Option<&str>,
) -> Result<CodexControls> {
    let snapshot = catalog
        .refresh_selected(context, "controls", Some(&[provider.to_owned()]))
        .await;
    let entry = snapshot
        .entries
        .iter()
        .find(|p| p.provider == provider)
        .context("unknown provider")?;
    ensure!(entry.enabled, "provider disabled");
    Ok(catalog.cached_controls(provider, context, model))
}

impl Host {
    pub(super) async fn validate_options(
        &self,
        actor: &Principal,
        location: &Value,
        provider: &str,
        model: Option<&str>,
        options: &Options,
    ) -> Result<()> {
        if options.is_empty() {
            return Ok(());
        }
        if self.config.read().await.catalog.enabled_adapter(provider)
            == Some(pilsner_catalog::Adapter::Mock)
        {
            pilsner_providers::MockFixture::parse(options)?;
            return Ok(());
        }
        let catalog = self.config.read().await.catalog.clone();
        if let Some((family, _)) = pilsner_domain::native_approval::select(options)
            .map_err(|message| anyhow::anyhow!("{message}"))?
        {
            ensure!(
                actor.origin == Origin::Local
                    && approval_adapter(catalog.enabled_adapter(provider)) == Some(family),
                "native approval settings require an exact local provider adapter"
            );
            if !options.contains_key("plan_mode") && !options.contains_key("service_tier") {
                return Ok(());
            }
        }
        let ctx = if location["workspaceId"].is_string() {
            self.provider_context(location).await?
        } else {
            let path = PathBuf::from(string(location, "cwd")?);
            ensure!(
                path.is_absolute() && tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()),
                "invalid working directory"
            );
            discovery_context(path)
        };
        ensure!(
            catalog.is_codex(provider),
            "provider does not support these options"
        );
        let input = json!({"provider":provider,"cwd":ctx.cwd,"workspaceId":location["workspaceId"],"model":model,"options":options});
        actor.check(
            self.policy.as_ref(),
            "refresh_providers_snapshot_request",
            &input,
        )?;
        let available = discover(&catalog, provider, &ctx, model).await?;
        actor.check(self.policy.as_ref(), "connect", &Value::Null)?;
        validate(options, &available)
    }

    async fn command_target(&self, m: &Value) -> Result<(String, DiscoveryContext)> {
        let id = string(m, "agentId")?;
        let target = self
            .db
            .call(move |db| {
                let Some(agent) = db.visible_agent(&id)? else {
                    return Ok(None);
                };
                let workspace = db.workspace(&agent.workspace_id)?;
                ensure!(
                    !workspace.archived && !agent.archived,
                    "agent or workspace archived"
                );
                Ok(Some((agent.provider, PathBuf::from(workspace.cwd))))
            })
            .await?;
        if let Some((provider, cwd)) = target {
            return Ok((provider, workspace_context(cwd)));
        }
        self.draft_target(&m["draftConfig"]).await
    }

    async fn draft_target(&self, m: &Value) -> Result<(String, DiscoveryContext)> {
        let provider = string(m, "provider")?;
        let cwd = string(m, "cwd")?;
        Ok((provider, self.provider_context(&json!({"cwd":cwd})).await?))
    }

    async fn query(&self, actor: &Principal, m: &Value) -> Result<Value> {
        let command = m["type"] == "list_commands_request";
        let draft = &m["draftConfig"];
        let (provider, ctx) = if command {
            self.command_target(m).await?
        } else {
            self.draft_target(draft).await?
        };
        let catalog = self.config.read().await.catalog.clone();
        let scope = json!({"provider":provider,"cwd":ctx.cwd,"agentId":m["agentId"]});
        actor.check(
            self.policy.as_ref(),
            "refresh_providers_snapshot_request",
            &scope,
        )?;
        let result = if command {
            let commands = catalog.commands(&provider, &ctx).await?;
            json!({"commands":commands})
        } else {
            let options = from_draft(draft)?;
            let available = if catalog.is_codex(&provider) {
                discover(&catalog, &provider, &ctx, draft["model"].as_str()).await?
            } else {
                ensure!(catalog.enabled(&provider), "provider unavailable");
                CodexControls::default()
            };
            validate(&options, &available)?;
            fields(&available, &json!(options))
        };
        actor.check(
            self.policy.as_ref(),
            "refresh_providers_snapshot_request",
            &scope,
        )?;
        Ok(result)
    }

    pub(super) async fn option_response(&self, actor: &Principal, m: &Value) -> Value {
        let kind = m["type"].as_str().unwrap_or_default();
        let mut payload = if kind == "list_commands_request" {
            json!({"agentId":m["agentId"],"commands":[]})
        } else {
            json!({"provider":m["draftConfig"]["provider"],"fetchedAt":chrono::Utc::now().to_rfc3339()})
        };
        match self.query(actor, m).await {
            Ok(fields) => {
                match kind {
                    "list_commands_request" => payload["commands"] = fields["commands"].clone(),
                    "list_provider_features_request" => {
                        payload["features"] = fields["features"].clone()
                    }
                    _ => {
                        payload["controls"] = fields["controls"].clone();
                        payload["options"] = fields["options"].clone();
                    }
                }
                payload["error"] = Value::Null;
            }
            Err(e) => payload["error"] = json!(e.to_string()),
        }
        payload["requestId"] = m["requestId"].clone();
        json!({"type":"session","message":{"type":kind.replace("request","response"),"payload":payload}})
    }
}
