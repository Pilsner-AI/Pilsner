//! Exercise desktop bridge launch, attachment, and input transport in a disposable home.
#![cfg(unix)]

use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::read_endpoint;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{io::AsRawFd, net::UnixStream, process::CommandExt},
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

fn check(output: Output, expected: Value, token: &str) -> Result<()> {
    assert!(!String::from_utf8_lossy(&output.stdout).contains(token));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(token));
    ensure!(output.status.success(), "bridge failed");
    assert_eq!(serde_json::from_slice::<Value>(&output.stdout)?, expected);
    assert!(output.stderr.is_empty());
    Ok(())
}

async fn desktop_login(url: &str, ticket: &str) -> Result<()> {
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    for first in [true, false] {
        let (mut socket, _) = connect_async(url).await?;
        let hello = json!({"type":"hello","clientId":"desktop-fixture","clientType":"browser",
            "protocolVersion":1,"capabilities":{"hello_rejection":true},
            "auth":{"kind":"localCredential","token":ticket}});
        socket.send(Message::Text(hello.to_string().into())).await?;
        let next = socket.next().await.context("no handshake reply")??;
        let response: Value = serde_json::from_slice(&next.into_data())?;
        if first {
            let info = &response["message"]["payload"];
            assert_eq!(info["status"], "server_info");
            assert_eq!(info["localCredentialAuth"], true);
            assert_ne!(info["features"]["pilsnerDesktopTickets"], true);
            socket.send(Message::Text(json!({"type":"session","message":{
                "type":"pilsner.request","action":"desktop.ticket","requestId":"nested","args":{}
            }}).to_string().into())).await?;
            let next = socket.next().await.context("missing decision")??;
            let reply: Value = serde_json::from_slice(&next.into_data())?;
            assert_eq!(reply["message"]["type"], "error");
            assert_eq!(reply["message"]["payload"]["requestId"], "nested");
        } else {
            assert_eq!(response["type"], "hello.rejected");
        }
    }
    Ok(())
}

#[tokio::test]
async fn desktop_bridge_reuses_the_verified_daemon_without_stopping_it() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    let (mut observer, inherited) = UnixStream::pair()?;
    observer.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
    let mut launch = bridge(&home);
    // Simulate an Electron control socket intentionally inherited by the helper.
    // SAFETY: the child only calls async-signal-safe fcntl on a live stream.
    unsafe {
        launch.pre_exec(move || {
            if libc::fcntl(inherited.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let first = launch.args(["--listen", "127.0.0.1:0"]).output()?;
    drop(launch);
    let ep = read_endpoint(&home)?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut cleanup = Client::connect(
        &format!("ws://{}/ws", ep.listen),
        Auth::Local(token.clone()),
    )
    .await?;
    let result = async {
        assert_eq!(cleanup.info["features"]["pilsnerDesktopTickets"], true);
        let expected = json!({"type":"ready","serverId":ep.server_id,"listen":ep.listen,"pid":ep.pid,"started":true});
        check(first, expected.clone(), &token)?;
        assert_eq!(observer.read(&mut [0])?, 0, "daemon retained the desktop socket");
        let second = bridge(&home).args(["--listen", "127.0.0.1:0"]).output()?;
        let mut expected = expected;
        expected["started"] = json!(false);
        check(second, expected, &token)?;
        let mut child = bridge(&home).spawn()?;
        child.stdin.take().unwrap().write_all(b"{\"type\":\"ticket\",\"id\":1}\n")?;
        let issued = child.wait_with_output()?;
        ensure!(issued.status.success() && issued.stderr.is_empty(), "ticket bridge failed");
        let bytes = String::from_utf8(issued.stdout)?;
        assert!(!bytes.contains(&token));
        let receipt: Value = serde_json::from_str(bytes.lines().nth(1).context("no ticket response")?)?;
        assert_eq!(receipt["type"], "ticket");
        assert_eq!(receipt["id"], 1);
        let ticket = receipt["ticket"].as_str().context("ticket missing")?;
        tokio::time::timeout(std::time::Duration::from_secs(10),
            desktop_login(&format!("ws://{}/ws",ep.listen), ticket)).await??;
        // Closing every helper must leave the daemon available.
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
