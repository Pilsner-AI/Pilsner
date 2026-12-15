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
            Err(error) if error.is::<AgentStreamDisconnected>() => loop {
                let delay = delays.next().context("could not resume agent stream")?;
                tokio::time::sleep(Duration::from_millis(delay)).await;
                match tokio::time::timeout(Duration::from_secs(8), super::connect(home, host)).await
                {
                    Ok(Ok(reconnected)) => {
                        ensure!(
                            reconnected.info["serverId"] == server,
                            "agent stream host identity changed while reconnecting"
                        );
                        *client = reconnected;
                        break;
                    }
                    Ok(Err(_)) | Err(_) => continue,
                }
            },
            Err(error) => return Err(error),
        }
    };
    if !compact {
        println!();
    }
    ensure!(
        state["status"] != "error",
        "agent {id} failed; inspect its logs"
    );
    Ok(())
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
