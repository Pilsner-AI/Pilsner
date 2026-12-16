mod inputs;
use super::{
    Rows,
    http::{Hub, InsufficientScope},
    prompt::choose,
    triggers,
};
use anyhow::{Context, Result, ensure};
use inputs::Manual;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, io::Read, path::PathBuf};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct Options {
    /// Omit in an interactive terminal to choose a manual trigger.
    trigger: Option<String>,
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

pub(super) async fn execute(hub: &Hub, options: Options, interactive: bool) -> Result<Rows> {
    let requested = options.trigger.as_deref().map(str::trim);
    ensure!(
        requested.is_none_or(|s| !s.is_empty()),
        "Empty trigger name"
    );
    ensure!(
        interactive || requested.is_some(),
        "Name the trigger to run: pilsner hub run <trigger>"
    );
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
    let prompt = prompt.trim();
    let mut flags = options.input;
    let names = validate_flags(&flags)?;
    let candidates = if interactive || !names.is_empty() {
        available(hub, requested).await?
    } else {
        Vec::new()
    };
    let (trigger, selected) = if let Some(name) = requested {
        (name, candidates.first())
    } else {
        ensure!(
            !candidates.is_empty(),
            "No enabled manual triggers are available on this Hub"
        );
        println!("Run a trigger on {}. Enter q to cancel.", hub.origin);
        let picked = choose(&candidates, "Trigger", |item| item.name.clone())?;
        (picked.name.as_str(), Some(picked))
    };
    let mut expected_revision = options.expected_version_id;
    if let Some(selected) = selected {
        let answers = selected.manual.complete(&names, prompt, interactive)?;
        // A definition can change while the terminal is waiting for an answer.
        if (requested.is_none() || !answers.is_empty())
            && let Some(revision) = selected.revision
        {
            ensure!(
                expected_revision.is_none_or(|id| id == revision),
                "Selected trigger differs from the expected revision. Review its configuration and retry."
            );
            expected_revision = Some(revision);
        }
        flags.extend(answers);
    }
    let checked = names.is_empty() || selected.is_some();
    let input = invocation(flags, prompt)?;
    let mut body = json!({"trigger":trigger,"projectSlug":options.project,"actor":options.actor,
        "deliveryKey":delivery,"input":input});
    if let Some(revision) = expected_revision {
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

struct Candidate {
    name: String,
    manual: Manual,
    revision: Option<Uuid>,
}

async fn available(hub: &Hub, requested: Option<&str>) -> Result<Vec<Candidate>> {
    let listing = match triggers::list(hub).await {
        Ok(list) => list,
        Err(error) if error.is::<InsufficientScope>() => {
            ensure!(
                requested.is_some(),
                "Name the trigger with pilsner hub run <trigger>; listing requires configuration:validate"
            );
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let mut candidates = Vec::new();
    for row in listing {
        if row.enabled
            && requested.is_none_or(|name| name == row.name)
            && inputs::safe_name(&row.name)
            && let Some(manual) = Manual::parse(&row.yaml, &row.format)
        {
            candidates.push(Candidate {
                name: row.name,
                manual,
                revision: row.revision,
            });
        }
    }
    candidates.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(candidates)
}

fn validate_flags(flags: &[String]) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    ensure!(flags.len() <= 128, "too many named inputs");
    for flag in flags {
        let (name, value) = flag.split_once('=').context("use --input name=value")?;
        ensure!(inputs::safe_name(name), "invalid input name");
        ensure!(
            !value.chars().any(|c| c.is_whitespace() || c == '\u{feff}'),
            "named input values cannot contain whitespace"
        );
        ensure!(names.insert(name.to_owned()), "duplicate input name");
    }
    Ok(names)
}

fn invocation(mut flags: Vec<String>, prompt: &str) -> Result<Value> {
    if !prompt.is_empty() {
        flags.push(prompt.to_owned());
    }
    let invocation = flags.join(" ");
    ensure!(
        invocation.len() <= 65_536,
        "prompt and inputs exceed 64 KiB"
    );
    Ok(if invocation.is_empty() {
        Value::Null
    } else {
        Value::String(invocation)
    })
}
