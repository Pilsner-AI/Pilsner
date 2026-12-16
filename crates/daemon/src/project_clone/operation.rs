use super::Repository;
use crate::{Host, access::Principal};
use anyhow::{Context, Result, bail, ensure};
use pilsner_storage::{DirectoryClaim, Project};
use pilsner_workspaces::project_directory::{CreatedDirectory, checkout::Stage};
use serde_json::json;
use std::{
    path::{Component, PathBuf},
    sync::Arc,
};
use tokio::{sync::watch, task::spawn_blocking};

const UNCERTAIN: &str =
    "The clone outcome is uncertain. Inspect the destination before starting another clone.";
const DENIED: &str = "Project clone access denied";

fn message(code: &str) -> &'static str {
    match code {
        "directory_exists" => "The checkout path is already in use",
        "permission_denied" => DENIED,
        "parent_directory_not_found" => "The destination directory is missing or has changed",
        "clone_failed" => {
            "Git could not clone the repository. Check repository access on the execution host."
        }
        "clone_timeout" => "Git clone timed out",
        "clone_interrupted" => "Git clone was interrupted by host shutdown",
        _ => "Could not prepare or publish the Git checkout",
    }
}

pub(crate) async fn execute(
    host: Arc<Host>,
    principal: Principal,
    key: String,
    repository: Repository,
    parent: PathBuf,
) -> Result<Project> {
    let _slot = host
        .project_clones
        .try_acquire()
        .context("Too many concurrent clones")?;
    ensure!(!*host.stop.borrow(), "Host is stopping");
    ensure!(
        parent.is_absolute()
            && !parent.components().any(|p| {
                p == Component::ParentDir || p.as_os_str().eq_ignore_ascii_case(".git")
            }),
        "Select an absolute checkout parent outside Git metadata"
    );
    let parent: PathBuf = parent.components().collect();
    let target = parent.join(&repository.name);
    let root = target.to_str().context("Invalid checkout path")?.to_owned();
    let home = tokio::fs::canonicalize(&host.home).await.context(DENIED)?;
    ensure!(
        !target.starts_with(&home) && !home.starts_with(&target),
        DENIED
    );
    let scope = json!({"cwd":root, "repoRoot":root, "repo":repository.display});
    let allowed = || {
        [
            "project.clone",
            "project.github.clone.request",
            "project.create",
            "file.write",
            "project.list.request",
        ]
        .iter()
        .all(|action| {
            principal
                .check(host.policy.as_ref(), action, &scope)
                .is_ok()
        })
    };
    ensure!(allowed(), DENIED);
    let reservation = (key.clone(), root.clone(), repository.remote.clone());
    let claim = host
        .db
        .call(move |db| db.reserve_project_clone(&reservation.0, &reservation.1, &reservation.2))
        .await
        .map_err(|_| anyhow::anyhow!("Clone reservation failed. Check the operation key."))?;
    match claim {
        DirectoryClaim::Published(project) => {
            ensure!(allowed(), DENIED);
            return Ok(project);
        }
        DirectoryClaim::Uncertain => bail!(UNCERTAIN),
        DirectoryClaim::Failed(code) => bail!(message(&code)),
        DirectoryClaim::Create => {}
    }
    let checkout = match stage(parent, &repository, &allowed, host.stop.subscribe()).await {
        Ok(checkout) => checkout,
        Err(reason) => {
            host.db
                .call(move |db| db.fail_project_clone(&key, reason))
                .await
                .context(UNCERTAIN)?;
            bail!(message(reason));
        }
    };
    // The directory is visible now. A failure to record it must not trigger
    // a second clone or delete a checkout that the user can already edit.
    ensure!(allowed(), DENIED);
    let project = host
        .db
        .call(move |db| {
            checkout.verify()?;
            db.publish_project_clone(&key, &root, &repository.remote)
        })
        .await
        .map_err(|_| anyhow::anyhow!(UNCERTAIN))?;
    let _ = host
        .events
        .send(json!({"projectChanged":project.id,"registered":true}));
    ensure!(allowed(), DENIED);
    Ok(project)
}

async fn stage(
    parent: PathBuf,
    repository: &Repository,
    allowed: &impl Fn() -> bool,
    stop: watch::Receiver<bool>,
) -> Result<CreatedDirectory, &'static str> {
    if !allowed() {
        return Err("permission_denied");
    }
    let name = repository.name.clone();
    let stage = spawn_blocking(move || Stage::new(&parent, &name))
        .await
        .map_err(|_| "filesystem_error")?
        .map_err(|e| e.code())?;
    let result = if allowed() {
        stage.clone_git(&repository.remote, stop.clone()).await
    } else {
        Err("permission_denied")
    };
    let permit = allowed();
    spawn_blocking(move || {
        result?;
        if *stop.borrow() {
            return Err("clone_interrupted");
        }
        if !permit {
            return Err("permission_denied");
        }
        stage.publish().map_err(|e| e.code())
    })
    .await
    .map_err(|_| "filesystem_error")?
}
