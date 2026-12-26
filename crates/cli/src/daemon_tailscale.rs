use crate::{
    Cli, connect_local, launch_scope,
    output::{Output, structured},
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{path::Path, time::Duration};

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// Check whether Tailscale is available and where the daemon listens.
    Status,
    /// Listen on the machine's Tailscale address after a password is configured.
    Enable,
    /// Stop accepting connections on the Tailscale listener.
    Disable,
}

pub(super) async fn execute(home: &Path, cli: &Cli, action: Action) -> Result<()> {
    ensure!(
        cli.host.is_none()
            && cli.key.is_none()
            && !launch_scope::Scope::from_env()?.is_bound()
            && std::env::var_os("PILSNER_AGENT_SERVER_ID").is_none(),
        "Tailscale management requires the local daemon owner outside an agent launch"
    );
    let id = uuid::Uuid::new_v4().to_string();
    let (request, response) = match action {
        Action::Status => (
            json!({"type":"daemon.get_status.request","requestId":id,"includeProviders":false}),
            "daemon.get_status.response",
        ),
        _ => (
            json!({"type":"daemon.tailscale.set.request","requestId":id,
                "enabled":matches!(action, Action::Enable)}),
            "daemon.tailscale.set.response",
        ),
    };
    let status = tokio::time::timeout(Duration::from_secs(8), async {
        let mut client = connect_local(home, true).await?;
        ensure!(
            client.info["features"]["tailscale"] == true,
            "The local daemon does not support Tailscale management"
        );
        client.send_session(request).await?;
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            let payload = &message["payload"];
            if payload["requestId"] != id {
                continue;
            }
            if message["type"] == response {
                return payload["tailscale"]
                    .is_object()
                    .then(|| payload["tailscale"].clone())
                    .context("Tailscale status is missing");
            }
            if message["type"] == "rpc_error" {
                anyhow::bail!(
                    "{}",
                    payload["error"]
                        .as_str()
                        .unwrap_or("Tailscale request refused")
                );
            }
        }
    })
    .await
    .context("Timed out waiting for the local daemon")??;
    if cli.quiet {
        println!("{}", status["state"].as_str().unwrap_or("unavailable"));
    } else if matches!(cli.output(), Output::Table) {
        let state = status["state"].as_str().unwrap_or("unavailable");
        if let Some(address) = status["address"].as_str() {
            println!("Tailscale: {state} at {address}");
        } else {
            println!("Tailscale: {state}");
        }
    } else {
        println!("{}", structured(cli.output(), &status));
    }
    Ok(())
}
