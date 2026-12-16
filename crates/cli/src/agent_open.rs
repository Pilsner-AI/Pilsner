//! Launch the installed Pilsner Desktop with an existing agent target.
use crate::{
    agent_inspect::{InspectError, snapshot},
    launch_scope::Scope,
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, anyhow};
use clap::Args;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

#[derive(Args)]
pub(super) struct Open {
    #[arg(value_name = "AGENT_ID")]
    agent_id: String,
    /// Use this server ID directly without consulting a daemon.
    #[arg(long, value_name = "SERVER_ID")]
    server: Option<String>,
}

pub(super) struct Failure(pub(super) &'static str, pub(super) &'static str);
pub(super) type Outcome<T> = std::result::Result<T, Failure>;

const UNCONFIRMED: Failure = Failure(
    "OPEN_FAILED",
    "Could not verify the agent on the selected daemon.",
);

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    options: Open,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let (server, agent) = open(home, host, options)
        .await
        .map_err(|Failure(code, message)| match output {
            Output::Table => anyhow!("{message}"),
            _ => RenderedError(structured(
                output,
                &json!({"error":{"code":code,"message":message}}),
            ))
            .into(),
        })?;
    if quiet {
        println!("{agent}");
    } else if matches!(output, Output::Table) {
        println!(
            "{:<37}  {:<36}  STATUS\n{agent:<37}  {server:<36}  opened",
            "AGENT ID", "SERVER ID"
        );
    } else {
        println!(
            "{}",
            structured(
                output,
                &json!({"agentId":agent,"serverId":server,"status":"opened"})
            )
        );
    }
    Ok(())
}

async fn open(home: &Path, host: Option<&str>, options: Open) -> Outcome<(String, String)> {
    guard_launch()?;
    let id = options.agent_id.trim();
    if !valid_id(id) {
        return Err(Failure("INVALID_AGENT_ID", "A valid agent ID is required."));
    }
    let (server_id, agent_id) = if let Some(server) = options.server.as_deref().map(str::trim) {
        if !valid_id(server) {
            return Err(Failure(
                "INVALID_SERVER_ID",
                "A valid server ID is required.",
            ));
        }
        (server.to_owned(), id.to_owned())
    } else {
        resolve(home, host, id).await?
    };
    launch(home, &server_id, DesktopTarget::Agent(&agent_id))?;
    Ok((server_id, agent_id))
}

pub(super) fn guard_launch() -> Outcome<()> {
    if !Scope::from_env().is_ok_and(|scope| !scope.is_bound()) {
        return Err(Failure(
            "OPEN_SCOPE",
            "Open Desktop outside an agent or workspace launch.",
        ));
    }
    if ["PILSNER_DESKTOP_CLI", "PASEO_DESKTOP_CLI"]
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|value| value == "1"))
    {
        return Err(Failure(
            "OPEN_FAILED",
            "Cannot open Desktop from its CLI passthrough.",
        ));
    }
    Ok(())
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

async fn resolve(home: &Path, host: Option<&str>, target: &str) -> Outcome<(String, String)> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut client = if host.is_some_and(|host| host.starts_with("ssh://")) {
        // The SSH connector applies its own deadline and reaps failed children.
        crate::connect(home, host).await.map_err(|_| UNCONFIRMED)?
    } else {
        timeout_at(deadline, crate::connect(home, host))
            .await
            .map_err(|_| UNCONFIRMED)?
            .map_err(|_| UNCONFIRMED)?
    };
    let found = async {
        let server = client.info["serverId"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or(Failure(
                "SERVER_ID_UNAVAILABLE",
                "The daemon did not report a valid server ID.",
            ))?
            .to_owned();
        let pilsner = client.info["features"]["pilsnerProjection"] == true;
        let agent = snapshot(&mut client, deadline, target, None, pilsner)
            .await
            .map_err(
                |error| match error.downcast_ref::<InspectError>().map(|e| e.code) {
                    Some("AGENT_NOT_FOUND") => Failure(
                        "AGENT_NOT_FOUND",
                        "Agent not found. Use pilsner ls to list agents.",
                    ),
                    Some("AMBIGUOUS_AGENT_ID") => {
                        Failure("AMBIGUOUS_AGENT_ID", "Use a longer agent ID prefix.")
                    }
                    _ => UNCONFIRMED,
                },
            )?;
        let id = agent["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or(UNCONFIRMED)?;
        Ok((server, id.to_owned()))
    }
    .await;
    let _ = client.close().await;
    found
}

pub(super) enum DesktopTarget<'a> {
    Agent(&'a str),
    Workspace(&'a str),
}

pub(super) fn launch(home: &Path, server: &str, target: DesktopTarget<'_>) -> Outcome<()> {
    let (kind, id) = match target {
        DesktopTarget::Agent(id) => ("agent", id),
        DesktopTarget::Workspace(id) => ("workspace", id),
    };
    let app = desktop_app().ok_or(Failure(
        "DESKTOP_NOT_FOUND",
        "Pilsner Desktop is not installed in a supported location.",
    ))?;
    let mut child = Command::new(app);
    child
        .arg(format!("--open-server={server}"))
        .arg(format!("--open-{kind}={id}"))
        .env("PILSNER_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in [
        "ELECTRON_RUN_AS_NODE",
        "ELECTRON_NO_ATTACH_CONSOLE",
        "PASEO_NODE_ENV",
        "PILSNER_PASSWORD",
        "PILSNER_HOST",
        "PILSNER_AGENT_ID",
        "PILSNER_WORKSPACE_ID",
        "PILSNER_AGENT_SERVER_ID",
        "PASEO_DESKTOP_CLI",
        "PILSNER_DESKTOP_CLI",
        "PILSNER_DESKTOP_RENDERER",
    ] {
        child.env_remove(name);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        child.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        child.creation_flags(0x00000008 | 0x00000200);
    }
    child
        .spawn()
        .map_err(|_| Failure("OPEN_FAILED", "Could not launch Pilsner Desktop."))?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn desktop_app() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let packaged = exe.as_deref().and_then(|exe| {
        let bin = exe.parent()?;
        let resources = bin.parent()?;
        if !bin.ends_with("bin") || !resources.ends_with("resources") {
            return None;
        }
        Some(resources.parent()?.join("pilsner-desktop"))
    });
    packaged
        .into_iter()
        .chain([
            PathBuf::from("/opt/Pilsner/pilsner-desktop"),
            PathBuf::from("/usr/bin/pilsner-desktop"),
        ])
        .find(|app| app.is_absolute() && app.is_file())
}

#[cfg(target_os = "macos")]
fn desktop_app() -> Option<PathBuf> {
    std::env::home_dir()
        .map(|home| home.join("Applications/Pilsner.app/Contents/MacOS/pilsner-desktop"))
        .into_iter()
        .chain([PathBuf::from(
            "/Applications/Pilsner.app/Contents/MacOS/pilsner-desktop",
        )])
        .find(|app| app.is_absolute() && app.is_file())
}

#[cfg(windows)]
fn desktop_app() -> Option<PathBuf> {
    let app = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("Programs/Pilsner/pilsner-desktop.exe");
    (app.is_absolute() && app.is_file()).then_some(app)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn desktop_app() -> Option<PathBuf> {
    None
}
