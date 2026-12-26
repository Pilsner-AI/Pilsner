//! Operator-declared launch choices, reported only from verified workspaces.
use super::{Connector, Job, Workspace, require};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    provider: String,
    model: Option<String>,
    mode: Option<String>,
    #[serde(rename = "thinkingOptionId")]
    thinking: Option<String>,
}

pub(super) struct Contract {
    workspaces: BTreeMap<String, Vec<Choice>>,
    last: tokio::sync::Mutex<Option<Instant>>,
}

impl Contract {
    pub(super) fn read(path: &Path) -> Result<Self> {
        ensure!(
            path.symlink_metadata()?.is_file(),
            "worker launch contract must be a regular file"
        );
        let file = std::fs::File::open(path).context("cannot open the worker launch contract")?;
        ensure!(
            file.metadata()?.is_file(),
            "worker launch contract must be a regular file"
        );
        let mut bytes = Vec::new();
        file.take(65_537).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 65_536,
            "worker launch contract exceeds 64 KiB"
        );
        let workspaces: BTreeMap<String, Vec<Choice>> = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid worker launch contract"))?;
        ensure!(
            !workspaces.is_empty()
                && workspaces.len() <= 32
                && workspaces
                    .values()
                    .all(|choices| !choices.is_empty() && choices.len() <= 32),
            "invalid worker launch contract"
        );
        Ok(Self {
            workspaces,
            last: tokio::sync::Mutex::new(None),
        })
    }

    pub(super) fn permits(&self, job: &Job) -> bool {
        self.workspaces.get(&job.workspace).is_some_and(|choices| {
            choices.iter().any(|choice| {
                choice.provider == job.agent.provider
                    && choice.model == job.agent.model
                    && choice.mode == job.agent.mode
                    && choice.thinking == job.agent.thinking
            })
        })
    }

    pub(super) async fn publish(&self, connector: &Connector) -> Result<()> {
        let mut last = self.last.lock().await;
        if last.is_some_and(|previous| previous.elapsed() < Duration::from_secs(20)) {
            return Ok(());
        }
        ensure!(
            self.workspaces
                .keys()
                .all(|id| connector.workspaces.contains(id)),
            "worker launch contract names a workspace outside the local grant"
        );
        let mut report = Vec::new();
        for (workspace, choices) in &self.workspaces {
            ensure!(
                choices
                    .iter()
                    .all(|choice| connector.providers.contains(&choice.provider)
                        && connector
                            .modes
                            .permits(&choice.provider, choice.mode.as_deref())
                        && connector
                            .thinking
                            .permits(&choice.provider, choice.thinking.as_deref())),
                "worker launch contract disagrees with the local provider grants"
            );
            let checked: Workspace = connector
                .cli(None, &["workspace", "inspect", "--", workspace])
                .await?;
            let Some(cwd) = checked
                .cwd
                .filter(|cwd| Path::new(cwd).is_absolute() && !cwd.chars().any(char::is_control))
            else {
                anyhow::bail!("worker launch contract workspace has no valid local directory");
            };
            require(
                checked.id == *workspace && !checked.archived,
                "worker launch contract workspace is not active",
            )?;
            report.push(json!({"workspace":workspace,"cwd":cwd,"agents":choices}));
        }
        connector.check_registration().await?;
        let response = connector
            .http
            .post(connector.url("/launch-contract")?)
            .bearer_auth(&connector.bearer)
            .json(&report)
            .send()
            .await?;
        ensure!(
            response.status() == reqwest::StatusCode::NO_CONTENT,
            "Hub did not accept the worker launch contract"
        );
        *last = Some(Instant::now());
        Ok(())
    }
}
