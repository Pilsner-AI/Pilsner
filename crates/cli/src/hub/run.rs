mod catalog;
mod failures;
mod inputs;
use super::{
    Rows,
    http::{Hub, InsufficientScope},
    prompt::choose,
    triggers,
};
use anyhow::{Context, Result, ensure};
pub(super) use failures::Failure;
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
    #[arg(long, short)]
    project: Option<String>,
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
    if requested.is_some_and(str::is_empty) || (!interactive && requested.is_none()) {
        return Err(Failure::new(
            "HUB_TRIGGER_REQUIRED",
            "Name the trigger to run: pilsner hub run <trigger>",
        )
        .into());
    }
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
    let explicit_key = options.delivery_key.is_some();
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
    let names = validate_flags(&flags).map_err(Failure::input)?;
    let project = options.project.as_deref().map(str::trim);
    let listed = if interactive || !names.is_empty() {
        Some(
            list(
                hub,
                requested,
                project.filter(|slug| inputs::safe_name(slug)),
            )
            .await?,
        )
    } else {
        None
    };
    let candidates = listed
        .as_ref()
        .map_or_else(Vec::new, |listing| catalog::available(listing, requested));
    let (trigger, selected) = if let Some(name) = requested {
        (name, candidates.first())
    } else {
        ensure!(
            !candidates.is_empty(),
            "No enabled manual triggers are available on this Hub"
        );
        println!("Run a trigger on {}. Enter q to cancel.", hub.origin);
        let picked =
            choose(&candidates, "Trigger", |item| item.name.clone()).map_err(Failure::input)?;
        (picked.name.as_str(), Some(picked))
    };
    let mut expected_revision = options.expected_version_id;
    // Hub checks the original delivery before routing a new one. A retry
    // pinned to a historical revision must not use the current schema.
    let replay_revision =
        expected_revision.filter(|_| project.is_some() && explicit_key && requested.is_some());
    let checked = names.is_empty()
        || selected.is_some()
        || (replay_revision.is_some()
            && listed
                .as_ref()
                .is_some_and(|listing| listing.project_workflows.is_some()));
    let selected = selected.filter(|item| item.applies_to(replay_revision));
    if let Some(selected) = selected {
        let answers = selected
            .manual
            .complete(&names, prompt, interactive)
            .map_err(Failure::input)?;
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
    let input = invocation(flags, prompt)?;
    let mut body = json!({"trigger":trigger,"projectSlug":project.unwrap_or("default"),"actor":options.actor,
        "deliveryKey":delivery,"input":input});
    if let Some(revision) = expected_revision {
        body["expectedVersionId"] = json!(revision);
    }
    let retry_revision = expected_revision.filter(|_| project.is_some());
    let result = match hub
        .post::<Receipt>("/api/v1/manual-runs", &body, StatusCode::OK)
        .await
    {
        Ok(result)
            if result.delivery_key == delivery && result.configured_trigger_name == trigger =>
        {
            result
        }
        Ok(_) => return Err(Failure::invalid_receipt(delivery, retry_revision).into()),
        Err(error) => {
            let attempt = failures::Attempt {
                hub,
                trigger,
                explicit_project: project.is_some(),
                delivery,
                explicit_key,
                retry_revision,
                manual: selected.map(|item| &item.manual),
                listed: listed.as_ref().map(|listing| listing.triggers.as_slice()),
            };
            return Err(attempt.explain(error).await.into());
        }
    };
    if !checked {
        eprintln!(
            "Hub accepted this delivery, but the CLI could not verify its named inputs against a readable trigger or project workflow."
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

async fn list(
    hub: &Hub,
    requested: Option<&str>,
    project: Option<&str>,
) -> Result<triggers::Listing> {
    match triggers::list_for_run(hub, project).await {
        Ok(list) => Ok(list),
        Err(error) if error.is::<InsufficientScope>() => {
            ensure!(
                requested.is_some(),
                "Name the trigger with pilsner hub run <trigger>; listing requires configuration:validate"
            );
            Ok(triggers::Listing::default())
        }
        Err(error) => Err(error),
    }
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
