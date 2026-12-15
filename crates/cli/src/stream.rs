use anyhow::{Context, Result, ensure};
use pilsner_client::{AgentStreamDisconnected, Client};
use serde_json::Value;
use std::{io::Write, path::Path, time::Duration};

pub(super) async fn follow(
    client: &mut Client,
    home: &Path,
    host: Option<&str>,
    id: &str,
    compact: bool,
) -> Result<()> {
    let server = client.info["serverId"]
        .as_str()
        .context("missing stream host identity")?
        .to_owned();
    let mut cursor = 0;
    let mut delays = [100, 250, 500].into_iter();
    let state = loop {
        match client
            .stream_agent(id, &mut cursor, |row| show(row, compact))
            .await
        {
            Ok(state) => break state,
            Err(error) if error.is::<AgentStreamDisconnected>() => {
                reconnect(client, home, host, &server, &mut delays).await?;
            }
            Err(error) => return Err(error),
        }
    };
    if !compact {
        writeln!(std::io::stdout().lock())?;
    }
    ensure!(
        state["status"] != "error",
        "agent {id} failed; inspect its logs"
    );
    Ok(())
}

pub(super) async fn reconnect(
    client: &mut Client,
    home: &Path,
    host: Option<&str>,
    server: &str,
    delays: &mut impl Iterator<Item = u64>,
) -> Result<()> {
    loop {
        let delay = delays.next().context("could not resume agent stream")?;
        tokio::time::sleep(Duration::from_millis(delay)).await;
        // The SSH handshake owns its deadline and must reap its subprocess.
        let attempt = super::connect(home, host);
        let connection = if host.is_some_and(|uri| uri.starts_with("ssh://")) {
            attempt.await
        } else {
            let Ok(result) = tokio::time::timeout(Duration::from_secs(8), attempt).await else {
                continue;
            };
            result
        };
        let Ok(reconnected) = connection else {
            continue;
        };
        if reconnected.info["serverId"] != server {
            let _ = reconnected.close().await;
            anyhow::bail!("agent stream host identity changed while reconnecting");
        }
        let previous = std::mem::replace(client, reconnected);
        let _ = previous.close().await;
        return Ok(());
    }
}

fn show(row: &Value, compact: bool) -> Result<()> {
    if compact {
        writeln!(std::io::stdout().lock(), "{row}")?;
    } else if row["kind"] == "text_delta" {
        let mut out = std::io::stdout().lock();
        out.write_all(row["data"]["text"].as_str().unwrap_or_default().as_bytes())?;
        out.flush()?;
    } else if row["kind"] == "failed" {
        eprintln!(
            "{}",
            row["data"]["message"].as_str().unwrap_or("provider error")
        );
    }
    Ok(())
}
