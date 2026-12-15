//! Shared launch bindings and request correlation for host directory pages.
use crate::launch_scope::{Scope, valid_id};
use anyhow::{Context, Result, bail, ensure};
use pilsner_client::Client;
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

pub(super) async fn workspace(
    client: &mut Client,
    scope: Scope,
    remote: bool,
    deadline: Instant,
) -> Result<Option<String>> {
    if scope.workspace.is_none() && scope.agent.is_none() {
        return Ok(None);
    }
    match std::env::var("PILSNER_AGENT_SERVER_ID") {
        Ok(server) => ensure!(
            client.info["serverId"] == server,
            "launch workspace belongs to a different host"
        ),
        Err(std::env::VarError::NotPresent) => ensure!(
            !remote,
            "cannot verify the launch workspace on a remote host"
        ),
        Err(_) => bail!("invalid PILSNER_AGENT_SERVER_ID launch scope"),
    }
    let Some(agent) = scope.agent else {
        return Ok(scope.workspace);
    };
    let payload = request(
        client,
        deadline,
        json!({"type":"fetch_agent_request","agentId":agent}),
        "fetch_agent_response",
    )
    .await?;
    let entry = &payload["agent"];
    ensure!(
        entry["id"] == agent,
        "host did not return the exact launch agent"
    );
    let resolved = entry["workspaceId"]
        .as_str()
        .filter(|w| valid_id(w, 256))
        .context("launch agent has no workspace")?;
    ensure!(
        scope.workspace.as_deref().is_none_or(|w| w == resolved),
        "launch agent is outside the inherited workspace"
    );
    Ok(Some(resolved.to_owned()))
}

pub(super) async fn request(
    client: &mut Client,
    deadline: Instant,
    mut query: Value,
    response: &str,
) -> Result<Value> {
    let id = Uuid::new_v4().to_string();
    query["requestId"] = json!(id);
    timeout_at(deadline, async {
        client.send_session(query).await?;
        loop {
            let mut frame = client.recv().await?;
            if frame["type"] != "session" {
                continue;
            }
            let message = &mut frame["message"];
            let payload = &message["payload"];
            if payload["requestId"] != id {
                continue;
            }
            match message["type"].as_str() {
                Some("error" | "rpc_error") => bail!(
                    "{}",
                    payload["error"]
                        .as_str()
                        .or(payload["message"].as_str())
                        .unwrap_or("Host rejected the directory request")
                ),
                Some(kind) if kind == response => {
                    if let Some(error) = payload["error"].as_str() {
                        bail!("{error}");
                    }
                    return Ok(message["payload"].take());
                }
                _ => {}
            }
        }
    })
    .await
    .context("directory request timed out")?
}
