//! Catalog-only Muse MSP exchange; it never creates a session.
use super::{Discovered, MAX_ENTRIES, Model, Rpc, ThinkingOption, text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashSet;

// Pinned MSP schema used by the Muse provider transport.
const FINGERPRINT: &str = "sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f";
const EFFORTS: &[&str] = &[
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

pub(super) async fn catalog(provider: &str, rpc: &mut Rpc) -> Result<Discovered> {
    let response = rpc
        .request(
            1,
            "initialize",
            json!({"clientInfo":{"name":"pilsner","version":env!("CARGO_PKG_VERSION")},
                "capabilities":{"experimentalApi":true,"requestedCapabilities":[]}}),
        )
        .await?;
    ensure!(
        response["schema"]["fingerprint"] == FINGERPRINT,
        "Muse MSP schema is unsupported"
    );
    rpc.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}))
        .await?;
    let response = rpc.request(2, "model/list", json!({})).await?;
    let records = response["models"]
        .as_array()
        .context("Muse model list is malformed")?;
    ensure!(
        records.len() <= MAX_ENTRIES,
        "Muse model list exceeded entry limit"
    );
    let mut ids = HashSet::new();
    let mut models = Vec::with_capacity(records.len());
    for record in records {
        let model = model(provider, record)?;
        ensure!(
            ids.insert(model.id.clone()),
            "Muse model list repeated an ID"
        );
        models.push(model);
    }
    Ok(Discovered {
        models,
        ..Default::default()
    })
}

fn effort(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|effort| EFFORTS.contains(effort))
        .context("Muse model uses an unknown reasoning effort")
}

fn model(provider: &str, record: &Value) -> Result<Model> {
    let token =
        |key| text(record, key).filter(|s| s.trim() == *s && !s.chars().any(char::is_control));
    let id = token("modelId").context("Muse model omitted its ID")?;
    token("providerId").context("Muse model omitted its native provider ID")?;
    let label = token("displayLabel").context("Muse model omitted its label")?;
    let mut model = Model::basic(provider, id, label);
    model.is_default = record["isDefault"]
        .as_bool()
        .context("Muse model omitted its default flag")?;
    model.context_window_max_tokens = match record.get("contextLimit") {
        Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .filter(|n| *n > 0)
                .context("Muse model context limit is malformed")?,
        ),
        None => anyhow::bail!("Muse model omitted its context limit"),
    };
    let advertised = match record.get("variants") {
        None => &[][..],
        Some(Value::String(kind)) if kind == "unknown" => &[][..],
        Some(Value::Array(items)) if items.len() <= EFFORTS.len() => items.as_slice(),
        _ => anyhow::bail!("Muse model reasoning variants are malformed"),
    };
    let efforts = if advertised.is_empty() {
        &EFFORTS[1..]
    } else {
        &advertised.iter().map(effort).collect::<Result<Vec<_>>>()?
    };
    let mut seen = HashSet::new();
    model.thinking_options = efforts
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .map(|id| ThinkingOption {
            id: id.into(),
            label: id.into(),
            description: None,
        })
        .collect();
    if let Some(value) = record
        .get("defaultReasoningEffort")
        .filter(|v| !v.is_null())
    {
        model.default_thinking_option_id = Some(effort(value)?.into());
    }
    Ok(model)
}
