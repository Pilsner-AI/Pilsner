//! Compact reports for launch profiles; never use another agent's quota.
use super::*;

pub struct ProfileTarget {
    pub provider: String,
    /// Effective model ID for the launch, when known without probing.
    pub model: Option<String>,
}

pub struct ProfileReport {
    /// Indexes in the caller's target list that share this account.
    pub targets: Vec<usize>,
    pub id: String,
    pub report: Value,
}

impl UsageService {
    pub async fn for_profiles(&self, targets: &[ProfileTarget]) -> Vec<ProfileReport> {
        if !self.enabled || targets.is_empty() {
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
            if account.agent_id.is_some() {
                return None;
            }
            let matched: Vec<_> = targets
                .iter()
                .enumerate()
                .filter_map(|(index, target)| {
                    (target.provider == provider
                        && account.models.as_ref().is_none_or(|models| {
                            target.model.as_ref().is_some_and(|id| models.contains(id))
                        }))
                    .then_some(index)
                })
                .collect();
            (!matched.is_empty()).then_some((matched, account))
        }))
        .map(|(targets, account)| async move {
            let id = account.id();
            let (source, label) = account.source.identity();
            let pending = json!({"sourceId":source,"sourceLabel":label,"status":"pending"});
            let report =
                match tokio::time::timeout_at(deadline, self.get(account, None, false)).await {
                    Ok(entry) => compact(&entry),
                    Err(_) => pending,
                };
            ProfileReport {
                targets,
                id,
                report,
            }
        })
        .buffer_unordered(4)
        .collect()
        .await;
        reports.sort_by(|a, b| a.id.cmp(&b.id));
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
