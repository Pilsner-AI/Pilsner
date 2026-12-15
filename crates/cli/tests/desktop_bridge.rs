//! Exercise desktop bridge launch, attachment, and input transport in a disposable home.
#![cfg(unix)]

use anyhow::{Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::read_endpoint;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_pilsner");

fn bridge(home: &Path) -> Command {
    let mut cli = Command::new(BIN);
    cli.env_remove("PILSNER_HOST")
        .env_remove("PILSNER_AGENT_ID")
        .env_remove("PILSNER_WORKSPACE_ID")
        .env("TOKIO_WORKER_THREADS", "2")
        .arg("--home")
        .arg(home)
        .args(["daemon", "desktop-bridge"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cli
}

#[tokio::test]
async fn desktop_bridge_does_not_start_for_invalid_targets_or_redirections() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("unused-home");
    for flags in [
        ["--listen", "0.0.0.0:0"],
        ["--listen", "[::]:0"],
        ["--key", "unsupported"],
        ["--host", "127.0.0.1:9"],
    ] {
        let result = bridge(&home).args(flags).output()?;
        assert!(
            !result.status.success() && result.stdout.is_empty(),
            "{flags:?}: {result:?}"
        );
        assert!(!home.exists());
    }
    for name in ["PILSNER_AGENT_ID", "PILSNER_WORKSPACE_ID"] {
        let result = bridge(&home).env(name, "fixture").output()?;
        assert!(!result.status.success() && result.stdout.is_empty());
        assert!(!home.exists());
    }
    let result = bridge(&home).stdin(Stdio::null()).output()?;
    assert!(!result.status.success() && result.stdout.is_empty());
    assert!(!home.exists());
    let hidden = Command::new(BIN).args(["daemon", "--help"]).output()?;
    assert!(!String::from_utf8(hidden.stdout)?.contains("desktop-bridge"));
    Ok(())
}

fn check(output: Output, supported: bool, expected: Value, token: &str) -> Result<()> {
    assert!(!String::from_utf8_lossy(&output.stdout).contains(token));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(token));
    if supported {
        ensure!(output.status.success(), "bridge failed: {output:?}");
        assert_eq!(serde_json::from_slice::<Value>(&output.stdout)?, expected);
        assert!(output.stderr.is_empty());
    } else {
        assert!(!output.status.success() && output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("does not support"));
    }
    Ok(())
}

#[tokio::test]
async fn desktop_bridge_reuses_the_verified_daemon_without_stopping_it() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    let first = bridge(&home).args(["--listen", "127.0.0.1:0"]).output()?;
    let ep = read_endpoint(&home)?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut cleanup = Client::connect(
        &format!("ws://{}/ws", ep.listen),
        Auth::Local(token.clone()),
    )
    .await?;
    let result = async {
        let supported = cleanup.info["features"]["pilsnerDesktopTickets"] == true;
        let expected = json!({"type":"ready","serverId":ep.server_id,"listen":ep.listen,"pid":ep.pid,"started":true});
        check(first, supported, expected.clone(), &token)?;
        let second = bridge(&home).args(["--listen", "127.0.0.1:0"]).output()?;
        let mut expected = expected;
        expected["started"] = json!(false);
        check(second, supported, expected, &token)?;
        // EOF and failed feature negotiation must leave the daemon available.
        assert_eq!(cleanup.request("status", json!({})).await?["pid"], ep.pid);
        Ok(())
    }.await;
    let _ = cleanup.request("daemon.stop", json!({})).await;
    for _ in 0..300 {
        if !home.join("runtime/endpoint.json").exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    result
}
