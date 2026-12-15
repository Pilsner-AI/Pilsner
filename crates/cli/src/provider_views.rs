//! CLI projections of the host's provider catalog.
use anyhow::{Context, Result, ensure};
use pilsner_client::Client;
use serde_json::{Value, json};

pub(crate) async fn ls(
    client: &mut Client,
    workspace: Option<String>,
    json_output: bool,
) -> Result<()> {
    let reply = client
        .request("provider.list", json!({"workspaceId": workspace}))
        .await?;
    let providers = reply["providers"]
        .as_array()
        .context("Host returned an invalid provider list")?;
    let rows: Vec<_> = providers.iter().filter_map(provider_row).collect();
    print_rows(
        &rows,
        &[
            ("PROVIDER", "provider"),
            ("LABEL", "label"),
            ("STATUS", "status"),
            ("ENABLED", "enabled"),
            ("DEFAULT MODE", "defaultMode"),
            ("MODES", "modes"),
        ],
        json_output,
    );
    Ok(())
}

pub(crate) async fn models(
    client: &mut Client,
    provider: String,
    thinking: bool,
    json_output: bool,
) -> Result<()> {
    let provider = provider_id(&provider)?;
    let reply = client
        .request("provider.tools.models", json!({"provider": provider}))
        .await
        .with_context(|| format!("Failed to fetch models for {provider}"))?;
    ensure!(
        reply["error"].is_null(),
        "Failed to fetch models for {provider}"
    );
    let models = reply["models"]
        .as_array()
        .context("Host returned an invalid provider model list")?;
    let rows: Vec<_> = models.iter().filter_map(model_row).collect();
    let columns = if thinking {
        &[
            ("ID", "id"),
            ("MODEL", "model"),
            ("THINKING IDS", "thinkingOptions"),
            ("DEFAULT THINKING", "defaultThinkingOptionId"),
        ][..]
    } else {
        &[
            ("ID", "id"),
            ("MODEL", "model"),
            ("DESCRIPTION", "description"),
        ][..]
    };
    print_rows(&rows, columns, json_output);
    Ok(())
}

pub(crate) async fn diagnostic(
    client: &mut Client,
    provider: String,
    json_output: bool,
) -> Result<()> {
    let provider = provider_id(&provider)?;
    let reply = client
        .request("provider.diagnostic", json!({"provider": provider}))
        .await?;
    ensure!(
        reply["provider"].as_str() == Some(provider.as_str()),
        "Host returned a diagnostic for a different provider"
    );
    let diagnostic = reply["diagnostic"]
        .as_str()
        .context("Host did not return a provider diagnostic")?;
    if json_output {
        println!("{}", json!({"provider":provider,"diagnostic":diagnostic}));
    } else {
        println!("{}", display_text(diagnostic, true));
    }
    Ok(())
}

fn provider_id(input: &str) -> Result<String> {
    let id = input.trim();
    ensure!(
        !id.is_empty()
            && id.len() <= 96
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "Invalid provider ID"
    );
    Ok(id.to_ascii_lowercase())
}

fn texts<'a>(value: &'a Value, field: &str) -> Vec<&'a str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row[field].as_str())
        .collect()
}

fn provider_row(entry: &Value) -> Option<Value> {
    let provider = entry["provider"].as_str().filter(|p| !p.is_empty())?;
    let enabled = entry["enabled"].as_bool()?;
    let status = match entry["status"].as_str() {
        Some("ready" | "available") => "available",
        Some("loading") => "loading",
        Some("error") => "error",
        Some("unavailable") => "unavailable",
        _ => "unknown",
    };
    Some(json!({
        "provider":provider,
        "label":entry["label"].as_str().unwrap_or(provider),
        "status":status,
        "enabled":if enabled { "Enabled" } else { "Disabled" },
        "defaultMode":entry["defaultModeId"].as_str().unwrap_or("default"),
        "modes":texts(&entry["modes"], "label").join(", "),
    }))
}

fn model_row(model: &Value) -> Option<Value> {
    let id = model["id"].as_str().filter(|id| !id.is_empty())?;
    let thinking = texts(&model["thinkingOptions"], "id");
    Some(json!({
        "id":id,
        "model":model["label"].as_str().unwrap_or(id),
        "description":model["description"].as_str().unwrap_or_default(),
        "thinkingOptionIds":thinking,
        "defaultThinkingOptionId":model["defaultThinkingOptionId"].as_str(),
        "thinkingOptions":if thinking.is_empty() { "none".to_owned() } else { thinking.join(", ") },
    }))
}

fn display_text(text: &str, multiline: bool) -> String {
    text.chars()
        .filter_map(|c| {
            if !c.is_control() || (multiline && matches!(c, '\n' | '\t')) {
                Some(c)
            } else if matches!(c, '\t' | '\r' | '\n') {
                Some(' ')
            } else {
                None
            }
        })
        .collect()
}

fn print_rows(rows: &[Value], columns: &[(&str, &str)], json_output: bool) {
    if json_output {
        println!("{}", json!(rows));
        return;
    }
    let headers: Vec<_> = columns
        .iter()
        .map(|(header, _)| (*header).to_owned())
        .collect();
    let rendered: Vec<Vec<_>> = rows
        .iter()
        .map(|row| {
            columns
                .iter()
                .map(|(_, field)| {
                    let fallback = if *field == "defaultThinkingOptionId" {
                        "auto"
                    } else {
                        "-"
                    };
                    display_text(row[*field].as_str().unwrap_or(fallback), false)
                })
                .collect()
        })
        .collect();
    let mut widths: Vec<_> = headers.iter().map(|text| text.chars().count()).collect();
    for row in &rendered {
        for (width, text) in widths.iter_mut().zip(row) {
            *width = (*width).max(text.chars().count());
        }
    }
    for row in std::iter::once(&headers).chain(&rendered) {
        for (index, (text, width)) in row.iter().zip(&widths).enumerate() {
            if index + 1 == widths.len() {
                println!("{text}");
            } else {
                print!("{text:<width$}  ");
            }
        }
    }
}
