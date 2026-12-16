//! Resolve a registered checkout without changing trust or running workspace setup.
use crate::{
    agent_open::{DesktopTarget, Failure, Outcome, guard_launch, launch, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, anyhow};
use clap::Args;
use pilsner_client::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

const UNCONFIRMED: Failure = Failure(
    "OPEN_FAILED",
    "Could not verify the workspace on the selected daemon.",
);
const MISSING_WORKSPACE: Failure = Failure(
    "WORKSPACE_NOT_FOUND",
    "No active workspace matches this target. Use pilsner workspace ls to find its ID.",
);
const MISSING_ROOT: Failure = Failure(
    "PROJECT_CHECKOUT_NOT_FOUND",
    "The project has no active workspace at its root. Select an existing workspace by ID.",
);
const AMBIGUOUS: Failure = Failure(
    "AMBIGUOUS_WORKSPACE",
    "More than one active workspace is registered at this path. Pass the workspace ID to open.",
);

#[derive(Args)]
pub(crate) struct Open {
    /// Exact workspace or project ID, or a registered directory (default: current directory).
    #[arg(value_name = "ID_OR_PATH")]
    target: Option<PathBuf>,
}

enum Target {
    Workspace(String),
    Project(String),
    Path(PathBuf),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Workspace {
    id: String,
    project_id: String,
    cwd: PathBuf,
    archived: bool,
}

#[derive(Deserialize)]
struct Project {
    id: String,
    root: PathBuf,
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    options: Open,
    project: bool,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let resolved = async {
        guard_launch()?;
        let target = target(options.target, host.is_some(), project)?;
        let (server, workspace) = resolve(home, host, target, project).await?;
        launch(home, &server, DesktopTarget::Workspace(&workspace))?;
        Ok((server, workspace))
    }
    .await;
    let (server, workspace) = resolved.map_err(|Failure(code, message)| match output {
        Output::Table => anyhow!("{message}"),
        _ => RenderedError(structured(
            output,
            &json!({"error":{"code":code,"message":message}}),
        ))
        .into(),
    })?;
    if quiet {
        println!("{workspace}");
    } else if matches!(output, Output::Table) {
        println!(
            "{:<37}  {:<36}  STATUS\n{workspace:<37}  {server:<36}  opened",
            "WORKSPACE ID", "SERVER ID"
        );
    } else {
        println!(
            "{}",
            structured(
                output,
                &json!({"workspaceId":workspace,"serverId":server,"status":"opened"})
            )
        );
    }
    Ok(())
}

fn target(path: Option<PathBuf>, remote: bool, project: bool) -> Outcome<Target> {
    let path = path.unwrap_or_else(|| PathBuf::from("."));
    if let Some(id) = path.to_str().filter(|id| valid_id(id)) {
        if id.starts_with("prj_") {
            return Ok(Target::Project(id.to_owned()));
        }
        if !project && (id.starts_with("ws_") || id.starts_with("wks_")) {
            return Ok(Target::Workspace(id.to_owned()));
        }
    }
    if remote {
        return Err(Failure(
            "REMOTE_OPEN_REQUIRES_ID",
            "Use an exact ID when opening a checkout on an explicit host.",
        ));
    }
    let directory = path
        .canonicalize()
        .ok()
        .filter(|path| path.is_dir())
        .ok_or(Failure(
            "CHECKOUT_PATH_NOT_FOUND",
            "The selected checkout directory does not exist.",
        ))?;
    Ok(Target::Path(directory))
}

async fn resolve(
    home: &Path,
    host: Option<&str>,
    target: Target,
    project: bool,
) -> Outcome<(String, String)> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut client = if host.is_some_and(|host| host.starts_with("ssh://")) {
        crate::connect(home, host).await.map_err(|_| UNCONFIRMED)?
    } else {
        timeout_at(deadline, crate::connect(home, host))
            .await
            .map_err(|_| UNCONFIRMED)?
            .map_err(|_| UNCONFIRMED)?
    };
    let result = timeout_at(deadline, async {
        let server = client.info["serverId"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or(UNCONFIRMED)?
            .to_owned();
        let row = find(&mut client, target, project).await?;
        if row.archived {
            return Err(MISSING_WORKSPACE);
        }
        if host.is_none() && !row.cwd.is_dir() {
            return Err(Failure(
                "CHECKOUT_PATH_NOT_FOUND",
                "The registered checkout directory is missing.",
            ));
        }
        if !valid_id(&row.id) {
            return Err(UNCONFIRMED);
        }
        Ok((server, row.id))
    })
    .await
    .map_err(|_| UNCONFIRMED);
    let _ = client.close().await;
    result?
}

async fn find(client: &mut Client, target: Target, project: bool) -> Outcome<Workspace> {
    let (path, project_id) = match target {
        Target::Workspace(id) => {
            let record = client
                .request("workspace.get", json!({"id":id}))
                .await
                .map_err(|error| {
                    if error.to_string().contains("workspace not found") {
                        MISSING_WORKSPACE
                    } else {
                        UNCONFIRMED
                    }
                })?;
            let row: Workspace = serde_json::from_value(record).map_err(|_| UNCONFIRMED)?;
            if row.id != id {
                return Err(UNCONFIRMED);
            }
            return Ok(row);
        }
        Target::Project(id) => {
            let row = find_project(client, |row| row.id == id).await?;
            (row.root, Some(row.id))
        }
        Target::Path(path) if project => {
            let row = find_project(client, |row| row.root == path).await?;
            (row.root, Some(row.id))
        }
        Target::Path(path) => (path, None),
    };
    let rows: Vec<Workspace> = list(client, "workspace.list").await?;
    let mut matches = rows.into_iter().filter(|row| {
        !row.archived
            && row.cwd == path
            && project_id.as_ref().is_none_or(|id| row.project_id == *id)
    });
    let row = matches.next().ok_or_else(|| {
        if project_id.is_some() {
            MISSING_ROOT
        } else {
            MISSING_WORKSPACE
        }
    })?;
    if matches.next().is_some() {
        return Err(AMBIGUOUS);
    }
    Ok(row)
}

async fn find_project(
    client: &mut Client,
    selected: impl Fn(&Project) -> bool,
) -> Outcome<Project> {
    let rows: Vec<Project> = list(client, "project.list").await?;
    let mut matches = rows.into_iter().filter(selected);
    let row = matches.next().ok_or(Failure(
        "PROJECT_NOT_FOUND",
        "No registered project matches this target.",
    ))?;
    if matches.next().is_some() {
        return Err(Failure(
            "AMBIGUOUS_PROJECT",
            "More than one project has this root. Pass the exact project ID.",
        ));
    }
    Ok(row)
}

async fn list<T: serde::de::DeserializeOwned>(
    client: &mut Client,
    action: &str,
) -> Outcome<Vec<T>> {
    let records: Value = client
        .request(action, json!({}))
        .await
        .map_err(|_| UNCONFIRMED)?;
    serde_json::from_value(records).map_err(|_| UNCONFIRMED)
}
