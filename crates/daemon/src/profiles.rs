//! Human-authored launch bundles, distinct from executable provider configuration.
use super::*;
use crate::access::{Origin, Principal};
use pilsner_usage::{ProfileReport, ProfileTarget};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AgentProfile {
    id: String,
    name: String,
    provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_option_id: Option<String>,
    #[serde(alias = "featureValues", skip_serializing_if = "Option::is_none")]
    options: Option<BTreeMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
}

pub(crate) fn validate(profiles: &[AgentProfile]) -> Result<()> {
    ensure!(
        profiles.len() <= 128 && serde_json::to_vec(profiles)?.len() <= 192 * 1024,
        "agentProfiles must contain at most 128 profiles and 192 KiB"
    );
    let mut seen = HashSet::new();
    for p in profiles {
        ensure!(seen.insert(&p.id), "duplicate agent profile ID");
        for field in [
            Some(&p.id),
            Some(&p.name),
            Some(&p.provider),
            p.icon.as_ref(),
            p.color.as_ref(),
            p.model.as_ref(),
            p.mode_id.as_ref(),
            p.thinking_option_id.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            ensure!(
                !field.trim().is_empty()
                    && field.trim() == field
                    && field.len() <= 512
                    && !field.chars().any(char::is_control),
                "invalid agent profile field"
            );
        }
        ensure!(
            p.provider.len() <= 96
                && p.provider
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "invalid agent profile provider"
        );
        for field in [&p.notes, &p.system_prompt].into_iter().flatten() {
            ensure!(
                field.len() <= 32 * 1024 && !field.contains('\0'),
                "invalid agent profile text"
            );
        }
        if let Some(options) = &p.options {
            provider_options::apply(&mut Default::default(), &json!(options))?;
        }
    }
    Ok(())
}

fn usage_model(profile: &AgentProfile, settings: &config::Settings) -> Option<String> {
    if !settings.catalog.enabled(&profile.provider) {
        return None;
    }
    let provider = settings.providers.get(&profile.provider);
    let model = profile
        .model
        .as_ref()
        .or_else(|| provider.and_then(|p| p.default_model.as_ref()))?;
    // Match launch's configured aliases without starting a provider or probing for defaults.
    Some(
        provider
            .and_then(|p| p.models.iter().find(|m| m.aliases.contains(model)))
            .map_or_else(|| model.clone(), |m| m.id.clone()),
    )
}

impl Host {
    pub(super) async fn list_profiles(&self, actor: &Principal, args: &Value) -> Result<Value> {
        ensure!(
            matches!(
                actor.origin,
                Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
            ),
            "local agent profile session required"
        );
        ensure!(
            args.as_object().is_some_and(|m| m.is_empty()),
            "list_profiles takes no arguments"
        );
        let (profiles, targets) = {
            let settings = self.config.read().await;
            let targets = settings
                .agent_profiles
                .iter()
                .map(|p| ProfileTarget {
                    provider: p.provider.clone(),
                    model: usage_model(p, &settings),
                })
                .collect::<Vec<_>>();
            (settings.agent_profiles.clone(), targets)
        };
        let mut result = json!({"profiles":profiles});
        if profiles.is_empty()
            || actor
                .check(self.policy.as_ref(), "provider.usage", &json!({}))
                .is_err()
        {
            return Ok(result);
        }
        let mut updates = self.usage.subscribe();
        let service = updates.borrow_and_update().clone();
        let reports = tokio::select! {
            biased;
            _ = updates.changed() => return Ok(result),
            reports = service.for_profiles(&targets) => reports,
        };
        actor.check(self.policy.as_ref(), "provider.tools.profiles", args)?;
        if reports.is_empty()
            || actor
                .check(self.policy.as_ref(), "provider.usage", &json!({}))
                .is_err()
        {
            return Ok(result);
        }
        let mut usage = BTreeMap::new();
        for ProfileReport {
            targets,
            id,
            report,
        } in reports
        {
            for i in targets {
                let ids = result["profiles"][i]
                    .as_object_mut()
                    .unwrap()
                    .entry("usageReportIds")
                    .or_insert_with(|| json!([]));
                ids.as_array_mut().unwrap().push(json!(id));
            }
            usage.insert(id, report);
        }
        result["usage"] = json!(usage);
        // Keep authored profiles usable when an optional usage response exceeds the CLI budget.
        if serde_json::to_vec(&result)?.len() > 448 * 1024 {
            return Ok(json!({"profiles":profiles}));
        }
        Ok(result)
    }
}
