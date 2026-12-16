use super::{
    Rows,
    discover::{self, Deployment},
    http::Hub,
};
use anyhow::{Context, Result, ensure};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct Options {
    /// Install the workflow in .paseo/hub.yml and .paseo/workflows/ for this project.
    #[arg(long, short)]
    project: Option<String>,
    /// Ask Hub to validate without activating a new version.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Installation {
    #[serde(flatten)]
    kind: Identity,
    version: u64,
    active: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Identity {
    Project {
        project_slug: String,
        version_id: Uuid,
    },
    Trigger {
        name: String,
        trigger_id: Uuid,
        revision_id: Uuid,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValidatedProject {
    project_slug: String,
    valid: bool,
}

#[derive(Deserialize)]
struct ValidatedTrigger {
    name: String,
    valid: bool,
}

pub(super) async fn execute(hub: &Hub, options: Options) -> Result<Rows> {
    let files = discover::discover(&std::env::current_dir()?, options.project.as_deref())?;
    match files {
        Deployment::Project { body, workflows } => {
            let mut data = if options.dry_run {
                let checked: ValidatedProject = hub
                    .post("/api/v1/configurations/validate", &body, StatusCode::OK)
                    .await?;
                ensure!(
                    checked.valid && checked.project_slug == body["projectSlug"],
                    "Hub did not validate the requested project"
                );
                json!({"projectSlug":checked.project_slug,"valid":true})
            } else {
                let installed: Installation = hub
                    .post("/api/v1/configurations/install", &body, StatusCode::CREATED)
                    .await?;
                ensure!(
                    matches!(&installed.kind, Identity::Project {project_slug, ..} if project_slug == &body["projectSlug"]),
                    "Hub returned a different project"
                );
                serde_json::to_value(installed)?
            };
            data["origin"] = json!(hub.origin);
            data["workflows"] = json!(workflows);
            Ok(Rows {
                data,
                id: if options.dry_run {
                    "projectSlug"
                } else {
                    "versionId"
                },
                columns: if options.dry_run {
                    &[
                        ("PROJECT", "projectSlug"),
                        ("VALID", "valid"),
                        ("WORKFLOWS", "workflows"),
                        ("HUB", "origin"),
                    ]
                } else {
                    &[
                        ("PROJECT", "projectSlug"),
                        ("VERSION", "version"),
                        ("VERSION ID", "versionId"),
                        ("ACTIVE", "active"),
                        ("WORKFLOWS", "workflows"),
                        ("HUB", "origin"),
                    ]
                },
            })
        }
        Deployment::Triggers(triggers) => {
            let mut names = BTreeSet::new();
            let mut rows = Vec::with_capacity(triggers.len());
            // Validate the whole batch first. Only submit the exact bytes already checked.
            for trigger in &triggers {
                let checked: ValidatedTrigger = hub
                    .post(
                        "/api/v1/triggers/validate",
                        &json!({"yaml":trigger.yaml}),
                        StatusCode::OK,
                    )
                    .await
                    .with_context(|| format!("cannot validate {}", trigger.path))?;
                ensure!(
                    checked.valid && !checked.name.is_empty(),
                    "Hub did not validate {}",
                    trigger.path
                );
                ensure!(
                    names.insert(checked.name.clone()),
                    "duplicate trigger name in {}",
                    trigger.path
                );
                rows.push(json!({"name":checked.name,"valid":true,"path":trigger.path,"origin":hub.origin}));
            }
            if !options.dry_run {
                for (index, trigger) in triggers.iter().enumerate() {
                    let installed: Installation = hub.post("/api/v1/triggers/install",
                        &json!({"yaml":trigger.yaml}), StatusCode::CREATED).await
                        .with_context(|| format!("installation of {} unconfirmed; {index} earlier installs confirmed", trigger.path))?;
                    ensure!(
                        matches!(&installed.kind, Identity::Trigger {name,..} if name == &rows[index]["name"]),
                        "Hub returned a different trigger for {}",
                        trigger.path
                    );
                    let mut result = serde_json::to_value(installed)?;
                    result["origin"] = json!(hub.origin);
                    result["path"] = json!(trigger.path);
                    rows[index] = result;
                }
            }
            Ok(Rows {
                data: Value::Array(rows),
                id: if options.dry_run { "name" } else { "triggerId" },
                columns: if options.dry_run {
                    &[
                        ("TRIGGER", "name"),
                        ("VALID", "valid"),
                        ("PATH", "path"),
                        ("HUB", "origin"),
                    ]
                } else {
                    &[
                        ("TRIGGER", "name"),
                        ("VERSION", "version"),
                        ("REVISION ID", "revisionId"),
                        ("ACTIVE", "active"),
                        ("PATH", "path"),
                        ("HUB", "origin"),
                    ]
                },
            })
        }
    }
}
