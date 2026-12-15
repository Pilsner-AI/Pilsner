//! Display the selected daemon's report of which settings it reloaded.
use crate::{
    agent_lifecycle::Format,
    launch_scope::Scope,
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, anyhow};
use pilsner_client::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::time::timeout;

const REQUEST: &str = "daemon.config.reload.request";
const RESPONSE: &str = "daemon.config.reload.response";
const FAILED: Failure = Failure(
    "DAEMON_RELOAD_FAILED",
    "Could not confirm that the daemon reloaded its configuration. Check daemon status and logs.",
);
const INVALID: Failure = Failure(
    "DAEMON_RELOAD_INVALID_REPORT",
    "The daemon did not return a valid reload report.",
);

struct Failure(&'static str, &'static str);

impl Failure {
    fn render(self, output: Output) -> anyhow::Error {
        match output {
            Output::Table => anyhow!("{}", self.1),
            _ => RenderedError(structured(
                output,
                &json!({"error":{"code":self.0,"message":self.1}}),
            ))
            .into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    applied_paths: Vec<String>,
    restart_required_paths: Vec<String>,
    override_controlled_paths: Vec<String>,
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    key: Option<&str>,
    format: Format,
) -> Result<()> {
    if !Scope::from_env().is_ok_and(|scope| !scope.is_bound()) {
        return Err(Failure(
            "DAEMON_RELOAD_SCOPE",
            "Reload host settings outside an agent or workspace launch.",
        )
        .render(format.output));
    }

    let mut client = crate::connect(home, host).await.map_err(|_| {
        Failure(
            "DAEMON_RELOAD_CONNECTION_FAILED",
            "Could not connect to the selected daemon. Check daemon status and authentication.",
        )
        .render(format.output)
    })?;
    let raw = format.raw_json && !format.quiet;
    let result = if raw {
        // Keep the legacy request and its compact acknowledgement on bare --json.
        request(&mut client, json!({}), key)
            .await
            .and_then(|value| {
                if value["reloaded"] == true {
                    Ok(None)
                } else {
                    Err(INVALID)
                }
            })
    } else {
        report(
            &mut client,
            host.is_some_and(|target| target.starts_with("ssh://")),
            key,
        )
        .await
        .map(Some)
    };
    // Reap SSH children even if capability negotiation or the request failed.
    let _ = client.close().await;
    match result.map_err(|failure| failure.render(format.output))? {
        None => println!("{}", json!({"reloaded":true})),
        Some(_) if format.quiet => println!("daemon-config"),
        Some(report) => report.render(format.output, host.is_none().then_some(home)),
    }
    Ok(())
}

async fn request(
    client: &mut Client,
    args: Value,
    key: Option<&str>,
) -> std::result::Result<Value, Failure> {
    match key {
        Some(key) => client.request_keyed("reload", args, key).await,
        None => client.request("reload", args).await,
    }
    .map_err(|error| {
        if error.to_string() == pilsner_daemon::INVALID_MODE_TRANSITIONS {
            Failure(
                "DAEMON_RELOAD_FAILED",
                pilsner_daemon::INVALID_MODE_TRANSITIONS,
            )
        } else {
            FAILED
        }
    })
}

async fn report(
    client: &mut Client,
    ssh: bool,
    key: Option<&str>,
) -> std::result::Result<Report, Failure> {
    let features = &client.info["features"];
    let value = match (
        features["daemonConfigReload"] == true,
        features["pilsnerReloadReport"] == true,
        ssh,
    ) {
        (true, true, _) => {
            let value = request(client, json!({"details":true}), key).await?;
            if value["reloaded"] != true {
                return Err(INVALID);
            }
            value
        }
        (true, false, false) => {
            if key.is_some() {
                return Err(Failure(
                    "DAEMON_RELOAD_KEY_UNSUPPORTED",
                    "This daemon's reload protocol does not support --key.",
                ));
            }
            pinned(client).await?
        }
        _ => {
            return Err(Failure(
                "DAEMON_RELOAD_UNSUPPORTED",
                "The selected daemon does not support a configuration reload report. Update the daemon or use --json for the legacy Pilsner reload.",
            ));
        }
    };
    let report: Report = serde_json::from_value(value).map_err(|_| INVALID)?;
    if [
        &report.applied_paths,
        &report.restart_required_paths,
        &report.override_controlled_paths,
    ]
    .iter()
    .any(|paths| paths.len() > 256 || paths.iter().any(|path| !valid_path(path)))
    {
        return Err(INVALID);
    }
    Ok(report)
}

fn valid_path(path: &str) -> bool {
    // Setting names are identifiers, never filesystem paths or config values.
    path.len() <= 256
        && path.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-$".contains(&b))
        })
}

async fn pinned(client: &mut Client) -> std::result::Result<Value, Failure> {
    let id = uuid::Uuid::new_v4().to_string();
    timeout(Duration::from_secs(60), async {
        client
            .send_session(json!({"type":REQUEST,"requestId":id}))
            .await?;
        loop {
            let mut frame = client.recv().await?;
            if frame["type"] != "session" || frame["message"]["payload"]["requestId"] != id {
                continue;
            }
            let message = &mut frame["message"];
            match message["type"].as_str() {
                Some(RESPONSE) => return Ok(message["payload"].take()),
                Some("rpc_error") if message["payload"]["requestType"] == REQUEST => {
                    return Err(anyhow!("daemon rejected reload"));
                }
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| FAILED)?
    .map_err(|_| FAILED)
}

impl Report {
    fn render(self, output: Output, home: Option<&Path>) {
        let restart = home.and_then(restart_command);
        if !matches!(output, Output::Table) {
            println!(
                "{}",
                structured(
                    output,
                    &json!({
                        "restartCommand":restart,
                        "appliedPaths":self.applied_paths,
                        "restartRequiredPaths":self.restart_required_paths,
                        "overrideControlledPaths":self.override_controlled_paths,
                    }),
                )
            );
            return;
        }
        println!("Configuration reloaded.");
        if !self.restart_required_paths.is_empty() {
            println!("\nWarning: These changes require a daemon restart:");
            for path in &self.restart_required_paths {
                println!("  {path}");
            }
            match restart {
                Some(command) => println!("\nRun: {command}"),
                None => println!("\nRestart this daemon on its host."),
            }
        }
        if !self.override_controlled_paths.is_empty() {
            println!("\nWarning: These settings are controlled by daemon launch overrides:");
            for path in &self.override_controlled_paths {
                println!("  {path}");
            }
        }
    }
}

fn restart_command(home: &Path) -> Option<String> {
    let home = home.to_str()?;
    if home.chars().any(char::is_control) {
        return None;
    }
    // POSIX shell quoting keeps the selected home literal when the hint is pasted.
    #[cfg(unix)]
    return Some(format!(
        "pilsner daemon restart --home '{}'",
        home.replace('\'', "'\\''")
    ));
    #[cfg(not(unix))]
    None
}
