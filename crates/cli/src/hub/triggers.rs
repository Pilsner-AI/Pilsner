use super::http::Hub;
use anyhow::{Context, Result, bail, ensure};
use reqwest::header::{HeaderMap, LINK};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{collections::BTreeSet, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
struct Page {
    triggers: Vec<Trigger>,
}

#[derive(Deserialize)]
struct ProjectPage {
    triggers: Vec<Trigger>,
    #[serde(rename = "projectWorkflows")]
    project_workflows: Option<Box<RawValue>>,
}

#[derive(Default)]
pub(super) struct Listing {
    pub triggers: Vec<Trigger>,
    pub project_workflows: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
pub(super) struct Trigger {
    id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub format: String,
    #[serde(rename = "revisionId")]
    pub revision: Option<Uuid>,
    pub yaml: String,
}

pub(super) async fn list(hub: &Hub) -> Result<Vec<Trigger>> {
    Ok(list_for_run(hub, None).await?.triggers)
}

pub(super) async fn list_for_run(hub: &Hub, project: Option<&str>) -> Result<Listing> {
    tokio::time::timeout(Duration::from_secs(90), fetch(hub, project))
        .await
        .context("Hub trigger listing timed out")?
}

async fn fetch(hub: &Hub, project: Option<&str>) -> Result<Listing> {
    let mut output = Vec::new();
    let mut cursor = None;
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut bytes = 0;
    let mut project_workflows = None;
    for page_number in 0..64 {
        let (rows, headers) = if page_number == 0 && project.is_some() {
            let (page, headers) = hub.trigger_page::<ProjectPage>(None, project).await?;
            project_workflows = page.project_workflows;
            (page.triggers, headers)
        } else {
            let (page, headers) = hub.trigger_page::<Page>(cursor.as_deref(), None).await?;
            (page.triggers, headers)
        };
        let continuation = next(&headers, rows.last().map(|row| row.name.as_str()))?;
        for row in rows {
            bytes += row.yaml.len();
            ensure!(
                output.len() < 512 && bytes <= 8 * 1024 * 1024,
                "Hub trigger listing exceeds the size limit"
            );
            ensure!(
                ids.insert(row.id) && names.insert(row.name.clone()),
                "Hub returned duplicate trigger identities; retry the listing"
            );
            ensure!(
                !row.yaml.is_empty() && !row.yaml.contains('\0'),
                "Hub returned invalid trigger YAML"
            );
            output.push(row);
        }
        cursor = continuation;
        if cursor.is_none() {
            return Ok(Listing {
                triggers: output,
                project_workflows,
            });
        }
    }
    bail!("Hub returned too many trigger pages")
}

fn next(headers: &HeaderMap, last: Option<&str>) -> Result<Option<String>> {
    // A pagination response can advance the local cursor, never choose another origin.
    let mut values = headers.get_all(LINK).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let last = last.context("Hub returned an empty trigger page with a continuation")?;
    ensure!(
        values.next().is_none()
            && value
                .to_str()
                .ok()
                .is_some_and(|text| text
                    == format!(r#"</api/v1/triggers?limit=25&after={last}>; rel="next""#)),
        "Hub returned an invalid trigger continuation"
    );
    Ok(Some(last.to_owned()))
}
