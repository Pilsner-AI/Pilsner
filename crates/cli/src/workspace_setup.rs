//! Opt in to setup scripts for an explicitly selected workspace.
use crate::{
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Result, anyhow};
use pilsner_client::Client;
use serde_json::json;
use std::{path::Path, time::Duration};
use tokio::time::timeout;
use uuid::Uuid;

const REQUEST: &str = "workspace.setup.run.request";
const RESPONSE: &str = "workspace.setup.run.response";

struct Failure(&'static str, &'static str);

const UNCONFIRMED: Failure = Failure(
    "WORKSPACE_SETUP_FAILED",
    "Could not confirm workspace setup. Check the workspace status before retrying.",
);
const REJECTED: Failure = Failure(
    "WORKSPACE_SETUP_FAILED",
    "The daemon refused workspace setup. Check the workspace and daemon status.",
);

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    workspace: &str,
    has_key: bool,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let started = setup(home, host, workspace, has_key).await.map_err(
        |Failure(code, message)| match output {
            Output::Table => anyhow!("{message}"),
            _ => RenderedError(structured(
                output,
                &json!({"error":{"code":code,"message":message}}),
            ))
            .into(),
        },
    )?;
    let status = if started {
        "started"
    } else {
        "already_allowed"
    };
    if quiet {
        println!("{workspace}");
    } else if matches!(output, Output::Table) {
        println!("{:<20}  STATUS\n{workspace:<20}  {status}", "WORKSPACE ID");
    } else {
        println!(
            "{}",
            structured(output, &json!({"workspaceId":workspace,"status":status}))
        );
    }
    Ok(())
}

async fn setup(
    home: &Path,
    host: Option<&str>,
    workspace: &str,
    has_key: bool,
) -> std::result::Result<bool, Failure> {
    if !Scope::from_env().is_ok_and(|scope| !scope.is_bound()) {
        return Err(Failure(
            "WORKSPACE_SETUP_SCOPE",
            "Run workspace setup outside an agent or workspace launch.",
        ));
    }
    if !valid_id(workspace, 256) {
        return Err(Failure(
            "INVALID_WORKSPACE_ID",
            "A valid workspace ID is required.",
        ));
    }
    if host.is_some_and(|host| host.starts_with("ssh://")) {
        return Err(Failure(
            "WORKSPACE_SETUP_UNSUPPORTED_TRANSPORT",
            "Workspace setup is unavailable over the Pilsner SSH bridge.",
        ));
    }
    if has_key {
        return Err(Failure(
            "INVALID_OPTIONS",
            "Workspace setup does not support --key.",
        ));
    }
    let mut client = crate::connect(home, host).await.map_err(|_| {
        Failure(
            "DAEMON_NOT_RUNNING",
            "Could not connect to the selected daemon. Check daemon status and authentication.",
        )
    })?;
    let result = if client.info["features"]["workspaceSetupRun"] == true {
        request(&mut client, workspace).await
    } else {
        Err(Failure(
            "DAEMON_UPDATE_REQUIRED",
            "Update the host to run workspace setup.",
        ))
    };
    let _ = client.close().await;
    result
}

async fn request(client: &mut Client, workspace: &str) -> std::result::Result<bool, Failure> {
    let id = Uuid::new_v4().to_string();
    timeout(Duration::from_secs(60), async {
        client
            .send_session(json!({"type":REQUEST,"requestId":id,"workspaceId":workspace}))
            .await
            .map_err(|_| UNCONFIRMED)?;
        loop {
            let frame = client.recv().await.map_err(|_| UNCONFIRMED)?;
            let message = &frame["message"];
            let payload = &message["payload"];
            if frame["type"] != "session" || payload["requestId"] != id {
                continue;
            }
            match message["type"].as_str() {
                Some(RESPONSE) => {
                    if payload["workspaceId"] != workspace {
                        return Err(UNCONFIRMED);
                    }
                    let started = payload["started"].as_bool().ok_or(UNCONFIRMED)?;
                    return match payload.get("error") {
                        Some(value) if value.is_null() => Ok(started),
                        Some(value) if value.is_string() && !started => Err(REJECTED),
                        _ => Err(UNCONFIRMED),
                    };
                }
                Some("rpc_error") if payload["requestType"] == REQUEST => return Err(REJECTED),
                Some("error") => return Err(REJECTED),
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| UNCONFIRMED)?
}
