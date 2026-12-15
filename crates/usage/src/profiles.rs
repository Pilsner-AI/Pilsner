//! Compact reports for launch profiles; never use another agent's quota.
use super::*;

impl UsageService {
    pub async fn for_profiles(&self, providers: &HashSet<&str>) -> Vec<(String, String, Value)> {
        if !self.enabled || providers.is_empty() {
            return vec![];
        }
        let Ok(_permit) = self.requests.try_acquire() else {
            return vec![];
        };
        let path = self.path.clone();
        let Ok(Ok(config)) = tokio::task::spawn_blocking(move || load_config(&path)).await else {
            return vec![];
        };
        let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
        let mut reports: Vec<_> = stream::iter(config.into_iter().filter_map(|account| {
            let provider = account
                .provider
                .as_deref()
                .unwrap_or(account.source.identity().0);
            if account.agent_id.is_some() || !providers.contains(provider) {
                return None;
            }
            Some((provider.to_owned(), account))
        }))
        .map(|(provider, account)| async move {
            let id = account.id();
            let (source, label) = account.source.identity();
            let pending = json!({"sourceId":source,"sourceLabel":label,"status":"pending"});
            let report =
                match tokio::time::timeout_at(deadline, self.get(account, None, false)).await {
                    Ok(entry) => compact(&entry),
                    Err(_) => pending,
                };
            (provider, id, report)
        })
        .buffer_unordered(4)
        .collect()
        .await;
        reports.sort_by(|a, b| a.1.cmp(&b.1));
        reports
    }
}

fn compact(entry: &Value) -> Value {
    let outcome = &entry["report"];
    let previous = &entry["lastSuccessful"];
    let available = if outcome["status"] == "available" {
        outcome
    } else {
        &previous["report"]
    };
    let mut result = json!({
        "sourceId":entry["sourceId"], "sourceLabel":entry["sourceLabel"],
        "account":entry["account"]["label"], "refresh":entry["refresh"],
        "status":outcome["status"], "fetchedAt":entry["fetchedAt"],
        "successfulAt":entry["successfulAt"], "lastSuccessfulAt":previous["fetchedAt"],
        "error":outcome["error"], "retryAt":outcome["retryAt"], "problem":outcome["problem"],
        "planLabel":available["planLabel"], "observedAt":available["observedAt"],
    });
    result.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    for (key, fields) in [
        (
            "windows",
            &["id", "label", "usedPct", "remainingPct", "resetsAt"][..],
        ),
        (
            "balances",
            &[
                "id",
                "label",
                "unit",
                "used",
                "remaining",
                "limit",
                "resetsAt",
            ][..],
        ),
        ("details", &["id", "label", "value"][..]),
    ] {
        if let Some(rows) = available[key].as_array().filter(|v| !v.is_empty()) {
            result[key] = Value::Array(
                rows.iter()
                    .map(|row| {
                        let mut item = json!({});
                        for field in fields {
                            if let Some(value) = row.get(*field) {
                                item[*field] = value.clone();
                            }
                        }
                        item
                    })
                    .collect(),
            );
        }
    }
    result
}
