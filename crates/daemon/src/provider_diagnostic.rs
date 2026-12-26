//! Read-only provider diagnostics without copying private catalog data.
use crate::{Host, dispatch::discovery_context};
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use pilsner_catalog::{Entry, Status};
use serde_json::{Value, json};
use std::time::Duration;

impl Host {
    pub(super) async fn inspect_installation(
        &self,
        kind: &str,
        provider: &str,
        request: &Value,
    ) -> Value {
        let slot = match kind {
            "provider.installation.inspect.request" => "installation",
            "provider.installation.check_updates.request" => "updateCheck",
            _ => "update",
        };
        let mut reply = json!({"provider":provider,slot:null,"error":null});
        if request.get("refresh").is_some_and(|v| !v.is_boolean()) {
            reply["error"] = json!("refresh must be a boolean");
            return reply;
        }
        let settings = self.config.read().await;
        let catalog = settings.catalog.clone();
        let has_updater = settings
            .providers
            .get(provider)
            .is_some_and(|provider| provider.update_command.is_some() && !provider.disabled);
        drop(settings);
        let context = discovery_context(self.home.clone());
        let id = provider.to_owned();
        // Re-resolve the executable on each inspection. No cached negative survives installation.
        let installed = tokio::task::spawn_blocking(move || catalog.installed(&id, &context)).await;
        match installed {
            Ok(Ok(found)) if slot == "installation" => {
                reply[slot] = json!({"inspection":{"status":if found {"installed"} else {"not_installed"}}, "canUpdate":has_updater});
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) => reply["error"] = json!("unknown provider ID"),
            Err(_) => reply["error"] = json!("provider inspection unavailable"),
        }
        reply
    }

    pub(super) async fn provider_diagnostic(&self, provider: &str) -> Result<Value> {
        ensure!(
            !provider.is_empty()
                && provider.len() <= 96
                && provider
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)),
            "unknown provider ID"
        );
        let context = discovery_context(self.home.clone());
        let catalog = self.config.read().await.catalog.clone();
        let provider = provider.to_owned();
        tokio::task::spawn_blocking(move || {
            // The cached snapshot resolves executable metadata but never starts a probe.
            let snapshot = catalog.snapshot(&context, "");
            let entry = snapshot
                .entries
                .iter()
                .find(|entry| entry.provider == provider)
                .context("unknown provider ID")?;
            Ok(diagnostic(entry, &snapshot.generated_at, context.max_age))
        })
        .await?
    }
}

fn diagnostic(entry: &Entry, generated_at: &str, max_age: Duration) -> Value {
    let mut recommendation = None;
    let (status, installation, cache) = if !entry.enabled {
        recommendation = Some("Enable this provider in the host configuration, then reload it.");
        ("Disabled", "Not reported while disabled", "Not applicable")
    } else if entry.requires_workspace() {
        recommendation = Some("Select an active workspace before refreshing this provider.");
        ("Workspace required", "Not checked", "Not applicable")
    } else {
        let installed = entry.status != Status::Unavailable;
        let freshness = entry.fetched_at.as_deref().map(|at| {
            let age = DateTime::parse_from_rfc3339(generated_at)
                .ok()
                .zip(DateTime::parse_from_rfc3339(at).ok())
                .and_then(|(now, then)| now.signed_duration_since(then).to_std().ok());
            match age {
                Some(age) if age < max_age => "Fresh",
                Some(_) => "Stale",
                None => "Unknown",
            }
        });
        let (status, cache) = match (entry.status, entry.error.is_some(), freshness) {
            (Status::Unavailable, _, freshness) => {
                recommendation =
                    Some("Install the provider or check its executable configuration on the host.");
                (
                    "Executable unavailable",
                    freshness.unwrap_or("No cached catalog"),
                )
            }
            (Status::Ready | Status::Error, true, freshness)
            | (Status::Error, false, freshness) => {
                recommendation = Some(
                    "Check the provider setup and sign-in on the host, then refresh its catalog.",
                );
                (
                    "Last catalog refresh failed",
                    if freshness.is_some() {
                        "Stale (retained last good catalog)"
                    } else {
                        "No cached catalog"
                    },
                )
            }
            (Status::Loading, _, _) => {
                recommendation = Some("Refresh this provider's catalog to populate the cache.");
                ("Catalog not yet cached", "Cold")
            }
            (Status::Ready, false, freshness) => {
                if freshness == Some("Stale") {
                    recommendation =
                        Some("Refresh this provider's catalog to update the cached results.");
                }
                ("Ready", freshness.unwrap_or("Static catalog"))
            }
        };
        (
            status,
            if installed {
                "Executable found"
            } else {
                "Executable not found"
            },
            cache,
        )
    };
    let diagnostic = format!(
        "Provider: {}\nEnabled: {}\nInstallation: {installation}\nStatus: {status}\nModels: {}\nModes: {}\nCache: {cache}",
        entry.provider,
        if entry.enabled { "Yes" } else { "No" },
        entry.models.len(),
        entry.modes.len()
    );
    let diagnostic = match recommendation {
        Some(action) => format!("{diagnostic}\nNext step: {action}"),
        None => diagnostic,
    };
    json!({"provider": entry.provider, "diagnostic": diagnostic})
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_catalog::Mode;

    const NOW: &str = "2026-12-15T17:00:00Z";
    const MAX_AGE: Duration = Duration::from_secs(60);
    const PRIVATE: &str = "private-provider-value";

    fn entry(enabled: bool, status: Status) -> Entry {
        Entry {
            provider: "fixture".into(),
            status,
            enabled,
            source: "custom".into(),
            label: PRIVATE.into(),
            description: Some(PRIVATE.into()),
            models: Vec::new(),
            modes: vec![Mode {
                id: PRIVATE.into(),
                label: PRIVATE.into(),
                description: Some(PRIVATE.into()),
                icon: None,
            }],
            default_mode_id: Some(PRIVATE.into()),
            error: None,
            fetched_at: None,
        }
    }

    #[test]
    fn diagnostic_distinguishes_disabled_missing_cold_and_static_catalogs() {
        for (entry, status, cache) in [
            (
                entry(false, Status::Unavailable),
                "Disabled",
                "Not applicable",
            ),
            (
                entry(true, Status::Unavailable),
                "Executable unavailable",
                "No cached catalog",
            ),
            (
                entry(true, Status::Loading),
                "Catalog not yet cached",
                "Cold",
            ),
            (entry(true, Status::Ready), "Ready", "Static catalog"),
        ] {
            let value = diagnostic(&entry, NOW, MAX_AGE);
            assert_eq!(value["provider"], "fixture");
            let text = value["diagnostic"].as_str().unwrap();
            assert!(text.contains(&format!("Status: {status}")));
            assert!(text.contains(&format!("Cache: {cache}")));
            assert!(!text.contains(PRIVATE));
        }
    }

    #[test]
    fn diagnostic_reports_refresh_failure_and_freshness_without_raw_catalog_data() {
        let mut entry = entry(true, Status::Ready);
        entry.fetched_at = Some("2026-12-15T16:59:30Z".into());
        let value = diagnostic(&entry, NOW, MAX_AGE);
        assert!(
            value["diagnostic"]
                .as_str()
                .unwrap()
                .contains("Cache: Fresh")
        );

        entry.error = Some(format!("/home/private/bin {PRIVATE}"));
        // A failed refresh invalidates even a recent successful catalog.
        let value = diagnostic(&entry, NOW, MAX_AGE);
        let text = value["diagnostic"].as_str().unwrap();
        assert!(text.contains("Status: Last catalog refresh failed"));
        assert!(text.contains("Cache: Stale"));
        assert!(text.contains("Models: 0\nModes: 1"));
        assert!(text.contains("Next step:"));
        assert!(!text.contains("/home/private/bin"));
        assert!(!text.contains(PRIVATE));
    }
}
