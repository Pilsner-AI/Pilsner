use super::{MAX_ENTRIES, Model, Rpc};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

pub(super) async fn models(id: &str, rpc: &mut Rpc, deadline: Instant) -> Option<Vec<Model>> {
    let inventory = timeout_at(
        deadline,
        rpc.request(
            4,
            "_goose/unstable/providers/list",
            json!({"providerIds":[]}),
        ),
    )
    .await
    .ok()?
    .ok()?;
    let mut models = configured_models(id, &inventory)?;
    if models.is_empty() {
        return None;
    }
    if let Ok(Some(default)) = timeout_at(deadline, default_model(rpc)).await {
        for model in &mut models {
            model.is_default = model.id == default;
        }
    }
    Some(models)
}

fn configured_models(id: &str, inventory: &Value) -> Option<Vec<Model>> {
    let entries = inventory["entries"].as_array()?;
    if entries.len() > MAX_ENTRIES {
        return None;
    }
    let mut models = Vec::new();
    let mut total = 0;
    for entry in entries {
        let provider = field(entry, "providerId").filter(|id| !id.contains('/'))?;
        let name = field(entry, "providerName")?;
        let configured = entry["configured"].as_bool()?;
        let available = entry["models"].as_array()?;
        total += available.len();
        if total > MAX_ENTRIES {
            return None;
        }
        for model in available {
            let name_id = field(model, "id")?;
            let label = field(model, "name")?;
            let key = namespaced(provider, name_id)?;
            if configured {
                let mut model = Model::basic(id, &key, label);
                model.description = Some(name.into());
                models.push(model);
            }
        }
    }
    Some(models)
}

async fn default_model(rpc: &mut Rpc) -> Option<String> {
    // Send both first: Goose can return them in either order.
    for (id, key) in [(5, "GOOSE_PROVIDER"), (6, "GOOSE_MODEL")] {
        rpc.send(json!({
            "jsonrpc":"2.0","id":id,"method":"_goose/unstable/config/read","params":{"key":key}
        }))
        .await
        .ok()?;
    }
    let (mut provider, mut model) = (None, None);
    while let Some(reply) = rpc.next_reply_or_notification().await.ok()? {
        if reply.get("method").is_some() {
            continue;
        }
        let target = match reply["id"].as_u64() {
            Some(5) => &mut provider,
            Some(6) => &mut model,
            _ => continue,
        };
        if target.is_none() {
            if !reply["error"].is_null() || reply["success"] == false {
                return None;
            }
            *target = Some(field(&reply["result"], "value")?.to_owned());
        }
        if let (Some(provider), Some(model)) = (&provider, &model) {
            return namespaced(provider, model);
        }
    }
    None
}

fn namespaced(provider: &str, model: &str) -> Option<String> {
    (!provider.contains('/') && provider.len() + 1 + model.len() <= 512)
        .then(|| format!("{provider}/{model}"))
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
}
