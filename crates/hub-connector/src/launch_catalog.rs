use super::Connector;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Catalog(tokio::sync::Mutex<Option<Instant>>);

impl Catalog {
    pub(super) async fn publish(&self, connector: &Connector) {
        let mut previous = self.0.lock().await;
        if previous.is_some_and(|last| last.elapsed() < Duration::from_secs(20)) {
            return;
        }
        *previous = Some(Instant::now());
        let mut report = Vec::new();
        for workspace in &connector.workspaces {
            let Ok(snapshot) = connector
                .cli::<Value>(None, &["provider", "list", "--workspace", workspace])
                .await
            else {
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
                            let thinking: Vec<_> = options(&model["thinkingOptions"])
                                .into_iter()
                                .filter(|choice| connector.thinking.permits(id, Some(choice)))
                                .collect();
                            Some((model_id, thinking))
                        })
                        .collect();
                    Some(json!({"id":id,"modes":modes,"models":models,"default_model":default}))
                })
                .take(32)
                .collect();
            report.push(json!({"workspace":workspace,"providers":providers}));
        }
        if connector.check_registration().await.is_err() {
            return;
        }
        if let Ok(url) = connector.url("/launch-catalog") {
            let _ = connector
                .http
                .post(url)
                .bearer_auth(&connector.bearer)
                .json(&report)
                .send()
                .await;
        }
    }
}
