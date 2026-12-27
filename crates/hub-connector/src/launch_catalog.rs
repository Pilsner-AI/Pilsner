use super::Connector;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Catalog(tokio::sync::Mutex<Option<Instant>>);

impl Catalog {
    pub(super) async fn publish(&self, connector: &Connector) -> Result<()> {
        let mut previous = self.0.lock().await;
        if previous.is_some_and(|last| last.elapsed() < Duration::from_secs(20)) {
            return Ok(());
        }
        *previous = Some(Instant::now());
        let mut report = Vec::new();
        for workspace in &connector.workspaces {
            let Ok(snapshot) = connector
                .cli::<Value>(None, &["provider", "list", "--workspace", workspace])
                .await
            else {
                ensure!(
                    !connector.options.catalog_only,
                    "Cannot read a granted workspace's provider choices; check the local daemon"
                );
                continue;
            };
            let providers: Vec<_> = snapshot["providers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| {
                    let id = row["provider"]
                        .as_str()
                        .filter(|id| connector.providers.contains(*id))?;
                    if row["enabled"] != true || row["status"] != "ready" || !row["error"].is_null()
                    {
                        return None;
                    }
                    let options = |value: &Value| {
                        value
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|option| option["id"].as_str().map(str::to_owned))
                            .collect::<Vec<_>>()
                    };
                    let modes: Vec<_> = options(&row["modes"])
                        .into_iter()
                        .filter(|mode| connector.modes.permits(id, Some(mode)))
                        .collect();
                    let mut default = None;
                    let mut native_options = BTreeMap::new();
                    let models: BTreeMap<_, _> = row["models"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(128)
                        .filter_map(|model| {
                            let model_id = model["id"].as_str()?;
                            if model["provider"] != id {
                                return None;
                            }
                            if model["isDefault"] == true {
                                default = Some(model_id);
                            }
                            let controls = &model["nativeOptions"];
                            let plan =
                                controls["plan_mode"] == true && connector.plan_mode.contains(id);
                            let tiers: Vec<_> = controls["service_tier"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .filter(|tier| connector.service_tier.permits(id, Some(tier)))
                                .take(32)
                                .collect();
                            if plan || !tiers.is_empty() {
                                native_options.insert(
                                    model_id,
                                    json!({"plan_mode":plan,"service_tier":tiers}),
                                );
                            }
                            let thinking: Vec<_> = options(&model["thinkingOptions"])
                                .into_iter()
                                .filter(|choice| connector.thinking.permits(id, Some(choice)))
                                .collect();
                            Some((model_id, thinking))
                        })
                        .collect();
                    let mut provider =
                        json!({"id":id,"modes":modes,"models":models,"default_model":default});
                    if !native_options.is_empty() {
                        provider["native_options"] = json!(native_options);
                    }
                    if let Ok(adapter) =
                        serde_json::from_value(row["nativeApprovalAdapter"].clone())
                    {
                        let approved = connector.native_approval.advertised(id, adapter);
                        if !approved.is_empty() {
                            provider["approval_options"] = json!(approved);
                        }
                    }
                    Some(provider)
                })
                .take(32)
                .collect();
            let mut catalog = json!({"workspace":workspace,"providers":providers});
            if connector.options.report_target_paths {
                let checked: super::Workspace = connector
                    .cli(None, &["workspace", "inspect", "--", workspace])
                    .await?;
                if let Some(cwd) = checked.cwd.filter(|cwd| {
                    cwd.starts_with('/') && cwd.len() <= 4096 && !cwd.chars().any(char::is_control)
                }) {
                    ensure!(
                        checked.id == *workspace && !checked.archived,
                        "Workspace is outside the active directory grant"
                    );
                    catalog["cwd"] = json!(cwd);
                    if connector.options.allow_trigger_worktrees {
                        catalog["worktrees"] = json!(true);
                    }
                }
            }
            report.push(catalog);
        }
        connector.check_registration().await?;
        let response = connector
            .http
            .post(connector.url("/launch-catalog")?)
            .bearer_auth(&connector.bearer)
            .json(&report)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Cannot reach Hub to report launch choices"))?;
        ensure!(
            response.status() == reqwest::StatusCode::NO_CONTENT,
            "Hub did not accept launch choices (HTTP {})",
            response.status().as_u16()
        );
        Ok(())
    }
}
