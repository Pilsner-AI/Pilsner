//! Keep human login, worker presence and workspace authority independent.
use super::{ask, choose, confirm, connection, runtime, verify};
use crate::hub::{credentials, http::Hub, login};
use anyhow::{Result, ensure};
use pilsner_hub_connector::{Registration, origin};
use std::path::Path;

pub(super) async fn operator(
    home: &Path,
    selected: Option<String>,
    key: Option<String>,
    worker: Option<&Registration>,
) -> Result<Option<Hub>> {
    // Do not attach a supplied key to a URL entered at a prompt.
    if key.is_some() || std::env::var_os("PILSNER_HUB_API_KEY").is_some() {
        return Hub::new(home, selected, key).map(Some);
    }
    let requested = selected.or_else(|| std::env::var("PILSNER_HUB_URL").ok());
    if let Some((target, saved)) = credentials::lookup(home, requested.as_deref())? {
        return Hub::new(home, Some(target), Some(saved)).map(Some);
    }
    let target = match requested {
        Some(url) => origin(&url)?,
        None => match worker {
            Some(worker) => worker.origin.clone(),
            None => origin(&ask("Self-hosted Hub URL")?)?,
        },
    };
    ensure!(
        worker.is_none_or(|w| w.origin == target),
        "Selected Hub differs from the registered worker"
    );
    println!(
        "Sign in to {target}. Setup needs configuration:validate; registration and new workspace grants need daemons:enroll. Deployment also needs configuration:install."
    );
    if !confirm("Start browser sign-in? [y/N]")? {
        return Ok(None);
    }
    login::authorize(
        home,
        Some(target.clone()),
        crate::hub::Reporter(crate::output::Output::Table, true),
    )
    .await?;
    Hub::new(home, Some(target), None).map(Some)
}

pub(super) async fn registration(
    home: &Path,
    hub: &Hub,
    saved: Option<Registration>,
) -> Result<Option<Registration>> {
    if let Some(worker) = saved {
        ensure!(
            worker.origin == hub.origin,
            "Selected Hub differs from the registered worker"
        );
        verify(home, &worker).await?;
        return Ok(Some(worker));
    }
    println!(
        "Registering on {} gives this machine a worker identity without access to workspaces or agents.",
        hub.origin
    );
    if !confirm("Register this machine? [y/N]")? {
        return Ok(None);
    }
    let worker = connection::register_identity(home, hub).await?;
    println!("Registered {} for presence only.", worker.name);
    Ok(Some(worker))
}

pub(super) async fn first_grant(
    home: &Path,
    cwd: &Path,
    hub: &Hub,
    worker: &Registration,
) -> Result<Option<(Registration, String)>> {
    println!("Execution is off. You can resume with pilsner hub init.");
    if !confirm("Set up workspace access? [y/N]")? {
        return Ok(None);
    }
    let choices = runtime::local_workspaces(home, cwd).await?;
    println!("Current directory: {cwd:?}");
    let workspace = if choices.is_empty() {
        if !confirm("Create a local workspace here? [y/N]")? {
            return Ok(None);
        }
        runtime::create_workspace(home, cwd).await?
    } else {
        choose(&choices, "Workspace", |id| id.escape_default().to_string())?.clone()
    };
    runtime::runtimes(home, cwd, &workspace).await?;
    println!(
        "Hub {} can dispatch work to {} for workspace {}. Agents can access its files and run commands if the connector and local permissions allow it.",
        hub.origin,
        worker.name,
        workspace.escape_default()
    );
    if !confirm("Allow Hub to run agents in this workspace? [y/N]")? {
        return Ok(None);
    }
    runtime::runtimes(home, cwd, &workspace).await?;
    let registered = connection::grant_initial(home, hub, worker, &workspace).await?;
    println!("Workspace access granted. Revoke with pilsner hub permissions revoke hub.execute.");
    Ok(Some((registered, workspace)))
}
