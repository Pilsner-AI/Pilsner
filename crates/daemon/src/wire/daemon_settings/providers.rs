//! Provider settings the desktop can view and edit without changing execution configuration.
use crate::config::{Config, ProviderConfig};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, sync::LazyLock};

struct BuiltinProviderSettings {
    id: &'static str,
    label: &'static str,
    probe: bool,
    disabled: bool,
}

// The catalog's built-ins have no stored ProviderConfig. Materialize these
// defaults only when settings first writes an override for a stock provider.
const BUILTIN_PROVIDER_SETTINGS: &[BuiltinProviderSettings] = &[
    BuiltinProviderSettings {
        id: "claude",
        label: "Claude",
        probe: false,
        disabled: false,
    },
    BuiltinProviderSettings {
        id: "codex",
        label: "Codex",
        probe: true,
        disabled: false,
    },
    BuiltinProviderSettings {
        id: "copilot",
        label: "Copilot",
        probe: false,
        disabled: false,
    },
    BuiltinProviderSettings {
        id: "opencode",
        label: "OpenCode",
        probe: true,
        disabled: false,
    },
    BuiltinProviderSettings {
        id: "pi",
        label: "Pi",
        probe: true,
        disabled: false,
    },
    BuiltinProviderSettings {
        id: "omp",
        label: "Oh My Pi",
        probe: true,
        disabled: true,
    },
];

#[derive(Deserialize)]
struct Recipe {
    title: String,
    description: String,
    command: Vec<String>,
    adapter: Option<String>,
}

static ACP_CATALOG: LazyLock<BTreeMap<String, Recipe>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("acp-catalog.json")).expect("valid generated ACP catalog")
});

fn catalog_add(id: &str, patch: &Value) -> Result<Value> {
    let recipe = ACP_CATALOG
        .get(id)
        .context("unsupported catalog provider")?;
    let expected = json!({
        "extends":"acp","label":recipe.title,"description":recipe.description,
        "command":recipe.command,"env":{},
    });
    ensure!(
        if recipe.adapter.is_some() {
            patch == &json!({"enabled":true})
        } else {
            patch == &expected
        },
        "unsupported catalog provider definition"
    );
    // Catalog settings register a command for later explicit use; they never probe it.
    Ok(json!({
        "catalogEntry":id,"adapter":recipe.adapter.as_deref().unwrap_or("acp"),"label":recipe.title,"description":recipe.description,
        "command":recipe.command[0],"args":recipe.command[1..],"probe":false,
    }))
}

fn catalog_owned(id: &str, provider: &ProviderConfig) -> bool {
    ACP_CATALOG.contains_key(id) && provider.catalog_entry.as_deref() == Some(id)
}

pub(super) fn project(config: &Config) -> Value {
    let mut providers = Map::new();
    for builtin in BUILTIN_PROVIDER_SETTINGS {
        providers.insert(
            builtin.id.to_owned(),
            json!({ "enabled": !builtin.disabled }),
        );
    }
    for (id, provider) in &config.providers {
        let mut entry = json!({ "enabled": !provider.disabled });
        if catalog_owned(id, provider) && ACP_CATALOG[id].adapter.is_none() {
            entry["extends"] = json!("acp");
        }
        if let Some(shown) = &provider.shown_models {
            entry["shownModels"] = json!(shown);
        }
        if !provider.additional_models.is_empty() {
            entry["additionalModels"] = json!(provider.additional_models);
        }
        providers.insert(id.clone(), entry);
    }
    Value::Object(providers)
}

pub(super) fn apply(doc: &mut Value, patch: &Value) -> Result<()> {
    let patches = patch.as_object().context("providers must be an object")?;
    ensure!(patches.len() <= 128, "too many provider changes");
    if patches.is_empty() {
        return Ok(());
    }
    let root = doc
        .as_object_mut()
        .context("daemon configuration must be an object")?;
    let mut providers = match root.get("providers") {
        None => Map::new(),
        Some(value) => value
            .as_object()
            .context("configured providers must be an object")?
            .clone(),
    };
    let mut changed = false;
    for (id, patch) in patches {
        let builtin = BUILTIN_PROVIDER_SETTINGS
            .iter()
            .find(|builtin| builtin.id == id);
        if !providers.contains_key(id) && builtin.is_none() {
            providers.insert(id.clone(), catalog_add(id, patch)?);
            changed = true;
            continue;
        }
        let fields = patch
            .as_object()
            .context("provider changes must be an object")?;
        if fields.is_empty() {
            continue;
        }
        let mut entry = match providers.get(id) {
            Some(value) => value
                .as_object()
                .context("configured provider must be an object")?
                .clone(),
            None => {
                let default = builtin.context("unknown provider")?;
                // A materialized built-in must keep the stock discovery defaults. Previously
                // configured entries already have their own probe opt-in semantics.
                let mut entry = Map::new();
                entry.insert("probe".into(), json!(default.probe));
                entry.insert("disabled".into(), json!(default.disabled));
                entry.insert("label".into(), json!(default.label));
                entry
            }
        };
        for (key, value) in fields {
            match key.as_str() {
                "enabled" => {
                    let enabled = value
                        .as_bool()
                        .context("provider enabled must be a boolean")?;
                    entry.insert("disabled".into(), json!(!enabled));
                }
                "shownModels" => {
                    ensure!(value.is_array(), "shownModels must be an array");
                    entry.insert(key.clone(), value.clone());
                }
                "additionalModels" => {
                    let models = value
                        .as_array()
                        .context("additionalModels must be an array")?;
                    ensure!(models.len() <= 256, "too many additional models");
                    for model in models {
                        let model = model
                            .as_object()
                            .context("additional model must be an object")?;
                        ensure!(
                            model.get("description").is_none_or(Value::is_string)
                                && model.get("isDefault").is_none_or(Value::is_boolean),
                            "invalid additional model metadata"
                        );
                    }
                    entry.insert(key.clone(), value.clone());
                }
                _ => anyhow::bail!("unsupported provider setting"),
            }
        }
        let candidate: ProviderConfig = serde_json::from_value(Value::Object(entry.clone()))
            .map_err(|_| anyhow::anyhow!("invalid provider model settings"))?;
        candidate.validate_model_preferences()?;
        let entry = Value::Object(entry);
        if providers.get(id) != Some(&entry) {
            providers.insert(id.clone(), entry);
            changed = true;
        }
    }
    if changed {
        root.insert("providers".into(), Value::Object(providers));
    }
    Ok(())
}

pub(super) fn remove(doc: &mut Value, entries: &Value, edits: Option<&Value>) -> Result<()> {
    let ids = entries
        .as_array()
        .filter(|ids| !ids.is_empty() && ids.len() <= 32)
        .context("removeProviders must be a bounded provider list")?;
    let providers = doc
        .get_mut("providers")
        .and_then(Value::as_object_mut)
        .context("no configured providers")?;
    let mut checked = std::collections::BTreeSet::new();
    for id in ids {
        let id = id.as_str().context("invalid provider ID")?;
        ensure!(checked.insert(id), "duplicate provider removal");
        ensure!(
            edits.is_none_or(|patch| patch.get(id).is_none()),
            "conflicting provider edits"
        );
        let provider: ProviderConfig =
            serde_json::from_value(providers.get(id).context("unknown provider")?.clone())?;
        ensure!(
            catalog_owned(id, &provider),
            "only catalog-added providers can be removed"
        );
    }
    for id in checked {
        providers.remove(id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_acp_registration_uses_pinned_recipes_and_does_not_probe() -> Result<()> {
        for (id, adapter) in [("fx", "acp"), ("goose", "goose"), ("hoplite", "hoplite")] {
            let mut doc = json!({"providers":{}});
            assert!(apply(&mut doc, &json!({id:{"enabled":true,"command":"other"}})).is_err());
            assert!(doc["providers"].as_object().unwrap().is_empty());
            apply(&mut doc, &json!({id:{"enabled":true}}))?;
            assert_eq!(doc["providers"][id]["adapter"], adapter);
            assert_eq!(doc["providers"][id]["command"], id);
            assert_eq!(doc["providers"][id]["args"], json!(["acp"]));
            assert_eq!(doc["providers"][id]["probe"], false);
            let cfg: Config = serde_json::from_value(doc.clone())?;
            cfg.catalog()?;
            assert_eq!(project(&cfg)[id], json!({"enabled":true}));
            remove(&mut doc, &json!([id]), None)?;
            assert!(doc["providers"].as_object().unwrap().is_empty());
        }
        Ok(())
    }

    #[test]
    fn provider_projection_and_patch_preserve_owner_fields_and_stock_probe_defaults() -> Result<()>
    {
        let mut doc = json!({"agentProfiles":[{"id":"fixture"}],"providers":{
            "codex":{"command":"/fixture/provider","args":["run"],"env":{"TOKEN":"fixture"},
                "probe":false,"probeArgs":["fixture"],"defaultModel":"fast",
                "models":[{"id":"owner-model","aliases":["fast"]}]}
        }});
        let original = doc.clone();
        apply(
            &mut doc,
            &json!({
                "codex":{"enabled":false,"shownModels":["owner-model","provider-dynamic"],
                    "additionalModels":[{"id":"extra","label":"Extra","description":"For review"}]},
                "pi":{"shownModels":["dynamic"]},
                "omp":{"additionalModels":[{"id":"extra","label":"Extra"}]}
            }),
        )?;
        assert_eq!(doc["agentProfiles"], original["agentProfiles"]);
        for key in [
            "command",
            "args",
            "env",
            "probe",
            "probeArgs",
            "models",
            "defaultModel",
        ] {
            assert_eq!(
                doc["providers"]["codex"][key],
                original["providers"]["codex"][key]
            );
        }
        assert_eq!(doc["providers"]["codex"]["disabled"], true);
        assert_eq!(doc["providers"]["pi"]["probe"], true);
        assert_eq!(doc["providers"]["omp"]["disabled"], true);
        let cfg = Config {
            providers: serde_json::from_value(doc["providers"].clone())?,
            ..Default::default()
        };
        cfg.catalog()?;
        let view = project(&cfg);
        assert_eq!(
            view["codex"],
            json!({"enabled":false,"shownModels":["owner-model","provider-dynamic"],
            "additionalModels":[{"id":"extra","label":"Extra","description":"For review"}]})
        );
        assert_eq!(view["copilot"], json!({"enabled":true}));
        assert_eq!(view["omp"]["enabled"], false);

        apply(
            &mut doc,
            &json!({"codex":{"enabled":true,"shownModels":[],"additionalModels":[]}}),
        )?;
        assert_eq!(
            doc["providers"]["codex"]["models"],
            original["providers"]["codex"]["models"]
        );
        assert_eq!(doc["providers"]["codex"]["disabled"], false);
        Ok(())
    }

    #[test]
    fn mixed_requests_fail_without_mutating_the_document() {
        let original = json!({"providers":{"codex":{
            "models":[{"id":"existing","aliases":["alias"]}],"defaultModel":"alias",
            "command":"/fixture/provider","probe":false
        }}});
        for patch in [
            json!({"claude":{"enabled":false},"unknown":{"enabled":true}}),
            json!({"codex":{"enabled":"true"}}),
            json!({"codex":{"probe":true}}),
            json!({"codex":{"command":"/unexpected"}}),
            json!({"codex":{"shownModels":["different"]}}),
            json!({"codex":{"shownModels":["alias"]}}),
            json!({"codex":{"shownModels":["alias","alias"]}}),
            json!({"codex":{"additionalModels":[{"id":"existing","label":"Conflict"}]}}),
            json!({"codex":{"additionalModels":[{"id":"alias","label":"Conflict"}]}}),
            json!({"codex":{"additionalModels":[{"id":"new","label":"Override","isDefault":true}]}}),
            json!({"codex":{"additionalModels":[{"id":"new","label":"Bad","aliases":["alias"]}]}}),
            json!({"codex":{"additionalModels":[{"id":"new","label":"Bad","description":null}]}}),
        ] {
            let mut doc = original.clone();
            assert!(apply(&mut doc, &patch).is_err(), "{patch}");
            assert_eq!(doc, original);
        }
    }

    #[test]
    fn additional_models_join_the_live_catalog_without_changing_alias_resolution() -> Result<()> {
        use pilsner_catalog::{DiscoveryContext, LaunchOptions};
        use std::path::PathBuf;
        let mut raw = json!({"providers":{"codex":{
            "command":"/fixture/bin","args":["custom"],"models":[{"id":"owner","aliases":["alias"]}],
            "defaultModel":"alias","probe":false
        }}});
        apply(
            &mut raw,
            &json!({"codex":{"shownModels":["owner"],"additionalModels":[{"id":"extra","label":"Extra"}]}}),
        )?;
        let cfg: Config = serde_json::from_value(raw)?;
        let catalog = cfg.catalog()?;
        let snapshot = catalog.snapshot(&DiscoveryContext::new("/fixture", ""), "test");
        let models = &snapshot
            .entries
            .iter()
            .find(|entry| entry.provider == "codex")
            .context("missing provider")?
            .models;
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "owner");
        assert_eq!(models[0].aliases, ["alias"]);
        assert!(models[0].is_default);
        assert_eq!((&*models[1].id, &*models[1].label), ("extra", "Extra"));
        let options = LaunchOptions::default();
        let native = catalog.launch("codex", PathBuf::from("/fixture"), "test", &options)?;
        assert_eq!(native.model.as_deref(), Some("owner"));
        assert_eq!(
            native.command.as_deref(),
            Some(std::path::Path::new("/fixture/bin"))
        );
        assert_eq!(native.args, ["custom"]);
        let extra = catalog.launch(
            "codex",
            PathBuf::from("/fixture"),
            "test",
            &LaunchOptions {
                model: Some("extra".into()),
                ..options
            },
        )?;
        assert_eq!(extra.model.as_deref(), Some("extra"));
        assert_eq!(native.env, extra.env);
        Ok(())
    }
}
