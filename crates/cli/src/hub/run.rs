use super::{
    Rows,
    http::{Hub, InsufficientScope},
    triggers,
};
use anyhow::{Context, Result, ensure};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct Options {
    trigger: String,
    /// Optional prompt text, supplied as one argument.
    prompt: Option<String>,
    #[arg(long, conflicts_with = "prompt")]
    prompt_file: Option<PathBuf>,
    /// Supply a declared input as name=value. May be repeated.
    #[arg(long, short = 'i', value_name = "NAME=VALUE")]
    input: Vec<String>,
    #[arg(long, default_value = "pilsner-cli")]
    actor: String,
    #[arg(long)]
    delivery_key: Option<String>,
    #[arg(long, short, default_value = "default")]
    project: String,
    /// Require a particular project version or standalone trigger revision.
    #[arg(long)]
    expected_version_id: Option<Uuid>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    trigger_run_id: Uuid,
    configured_trigger_name: String,
    workflow_status: String,
    delivery_key: String,
    provider_event_receipt_id: Uuid,
}

pub(super) async fn execute(hub: &Hub, options: Options) -> Result<Rows> {
    let prompt = if let Some(path) = options.prompt_file {
        let file = std::fs::File::open(path).context("cannot open Hub prompt file")?;
        ensure!(file.metadata()?.is_file(), "use a regular prompt file");
        let mut text = String::new();
        file.take(65_537)
            .read_to_string(&mut text)
            .context("cannot read UTF-8 prompt")?;
        ensure!(text.len() <= 65_536, "prompt file exceeds 64 KiB");
        text
    } else {
        options.prompt.unwrap_or_default()
    };
    let delivery = options
        .delivery_key
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let delivery = delivery.trim();
    ensure!(
        !delivery.is_empty()
            && delivery.chars().count() <= 200
            && !delivery.chars().any(char::is_control),
        "invalid Hub delivery key"
    );
    let (input, names) = invocation(options.input, prompt.trim())?;
    let trigger = options.trigger.trim();
    let checked = names.is_empty() || check_names(hub, trigger, &names).await?;
    let mut body = json!({"trigger":trigger,"projectSlug":options.project,"actor":options.actor,
        "deliveryKey":delivery,"input":input});
    if let Some(revision) = options.expected_version_id {
        body["expectedVersionId"] = json!(revision);
    }
    let result: Receipt = hub
        .post("/api/v1/manual-runs", &body, StatusCode::OK)
        .await
        .with_context(|| {
            format!("Hub run not confirmed; reuse --delivery-key {delivery} when retrying")
        })?;
    ensure!(
        result.delivery_key == delivery && result.configured_trigger_name == trigger,
        "Hub receipt did not match the request; reuse --delivery-key {delivery} when retrying"
    );
    if !checked {
        eprintln!(
            "Hub accepted this delivery, but the CLI could not verify its named inputs against a readable standalone trigger."
        );
    }
    let mut data = serde_json::to_value(result)?;
    data["origin"] = json!(hub.origin);
    Ok(Rows {
        data,
        id: "triggerRunId",
        columns: &[
            ("TRIGGER", "configuredTriggerName"),
            ("RUN ID", "triggerRunId"),
            ("STATUS", "workflowStatus"),
            ("DELIVERY KEY", "deliveryKey"),
            ("HUB", "origin"),
        ],
    })
}

async fn check_names(
    hub: &Hub,
    trigger: &str,
    names: &std::collections::BTreeSet<String>,
) -> Result<bool> {
    let listings = match triggers::list(hub).await {
        Ok(list) => list,
        Err(error) if error.is::<InsufficientScope>() => return Ok(false),
        Err(error) => return Err(error),
    };
    let Some((_, yaml)) = listings.into_iter().find(|(name, _)| name == trigger) else {
        return Ok(false);
    };
    #[derive(Deserialize)]
    struct Definition {
        on: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
        #[serde(default)]
        inputs: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
    }
    let Ok(definition) = serde_yaml::from_str::<Definition>(&yaml) else {
        return Ok(false);
    };
    if !definition.on.contains_key("manual.run") {
        return Ok(false);
    }
    for name in names {
        ensure!(
            definition.inputs.contains_key(name),
            "manual trigger has no input named {name}"
        );
    }
    Ok(true)
}

fn invocation(
    mut flags: Vec<String>,
    prompt: &str,
) -> Result<(Value, std::collections::BTreeSet<String>)> {
    let mut names = std::collections::BTreeSet::new();
    ensure!(flags.len() <= 128, "too many named inputs");
    for flag in &flags {
        let (name, value) = flag.split_once('=').context("use --input name=value")?;
        ensure!(
            name.len() <= 64
                && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b)),
            "invalid input name"
        );
        ensure!(
            !value.chars().any(|c| c.is_whitespace() || c == '\u{feff}'),
            "named input values cannot contain whitespace"
        );
        ensure!(names.insert(name.to_owned()), "duplicate input name");
    }
    if !prompt.is_empty() {
        flags.push(prompt.to_owned());
    }
    let invocation = flags.join(" ");
    ensure!(
        invocation.len() <= 65_536,
        "prompt and inputs exceed 64 KiB"
    );
    Ok((
        if invocation.is_empty() {
            Value::Null
        } else {
            Value::String(invocation)
        },
        names,
    ))
}
