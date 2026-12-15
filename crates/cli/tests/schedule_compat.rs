//! A host that ignores unknown options must never create an unbounded job.
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::time::Duration;
use tokio::{net::TcpListener, process::Command, time::timeout};
use tokio_tungstenite::{accept_async, tungstenite::Message};

#[tokio::test]
async fn missing_relative_expiry_feature_stops_the_cli_before_dispatch() -> Result<()> {
    let home = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    let host = async {
        let mut socket = accept_async(listener.accept().await?.0).await?;
        let hello = socket.next().await.context("missing hello")??;
        assert!(hello.is_text());
        let info = json!({"type":"session","message":{"type":"status","payload":{
            "status":"server_info","serverId":"fixture","protocolVersion":1,"features":{}
        }}});
        socket.send(Message::Text(info.to_string().into())).await?;
        while let Some(Ok(frame)) = socket.next().await {
            assert!(
                !frame.is_text(),
                "client sent a request to an incompatible host"
            );
        }
        Ok::<_, anyhow::Error>(())
    };
    let cli = async {
        let result = Command::new(env!("CARGO_BIN_EXE_pilsner"))
            .env_clear()
            .env("PILSNER_PASSWORD", "test-only-fixture")
            .arg("--home")
            .arg(home.path())
            .args([
                "--host",
                &address,
                "schedule",
                "create",
                "test expiry",
                "--provider",
                "codex",
                "--cwd",
                "/project",
                "--every",
                "1d",
                "--expires-in",
                "2d",
            ])
            .kill_on_drop(true)
            .output()
            .await?;
        assert!(!result.status.success());
        assert!(String::from_utf8(result.stderr)?.contains("does not support --expires-in"));
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(15), async {
        tokio::try_join!(host, cli)
    })
    .await??;
    Ok(())
}
