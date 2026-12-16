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
    // A failed launch has no endpoint. Report the bridge failure before trying to read it.
    ensure!(
        first.status.success(),
        "desktop bridge startup failed ({}): {}",
        first.status,
        String::from_utf8_lossy(&first.stderr).trim()
    );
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

async fn foreground(
    home: &Path,
    listen: &str,
) -> Result<(tokio::process::Child, pilsner_daemon::Endpoint)> {
    let mut child = tokio::process::Command::new(BIN)
        .env_remove("PILSNER_HOST")
        .env_remove("PILSNER_AGENT_ID")
        .env_remove("PILSNER_WORKSPACE_ID")
        .env("TOKIO_WORKER_THREADS", "2")
        .arg("--home")
        .arg(home)
        .args(["daemon", "run", "--listen", listen])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let id = child.id().context("no daemon process ID")?;
    let ep = tokio::time::timeout(std::time::Duration::from_secs(45), async {
        loop {
            if let Some(status) = child.try_wait()? {
                anyhow::bail!("fixture daemon exited: {status}");
            }
            if let Ok(ep) = read_endpoint(home)
                && ep.pid == id
            {
                return Ok(ep);
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await??;
    Ok((child, ep))
}

async fn stop_fixture(home: &Path, child: &mut tokio::process::Child) -> Result<()> {
    let ep = read_endpoint(home)?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(&format!("ws://{}/ws", ep.listen), Auth::Local(token)).await?;
    assert_eq!(
        client.request("daemon.stop", json!({})).await?["stopping"],
        true
    );
    let status = tokio::time::timeout(std::time::Duration::from_secs(45), child.wait()).await??;
    assert!(status.success(), "fixture daemon failed: {status}");
    assert!(!home.join("runtime/endpoint.json").exists());
    Ok(())
}

type BridgeOutput = tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>;

async fn frame(output: &mut BridgeOutput) -> Result<Value> {
    let line = tokio::time::timeout(std::time::Duration::from_secs(5), output.next_line())
        .await??
        .context("desktop bridge closed")?;
    Ok(serde_json::from_str(&line)?)
}

async fn ask(
    input: &mut tokio::process::ChildStdin,
    output: &mut BridgeOutput,
    id: u64,
) -> Result<Value> {
    use tokio::io::AsyncWriteExt;
    input
        .write_all(format!("{}\n", json!({"type":"ticket","id":id})).as_bytes())
        .await?;
    let reply = frame(output).await?;
    assert_eq!(reply["id"], id);
    Ok(reply)
}

#[tokio::test]
async fn desktop_bridge_reattaches_only_to_the_original_host() -> Result<()> {
    use tokio::io::AsyncBufReadExt;
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    let (mut host, original) = foreground(&home, "127.0.0.1:0").await?;
    let mut command = tokio::process::Command::from(bridge(&home));
    let mut child = command.kill_on_drop(true).spawn()?;
    let mut input = child.stdin.take().context("no bridge input")?;
    let mut output =
        tokio::io::BufReader::new(child.stdout.take().context("no bridge output")?).lines();
    assert_eq!(
        frame(&mut output).await?,
        json!({"type":"ready","serverId":original.server_id,
        "listen":original.listen,"pid":original.pid,"started":false})
    );
    assert_eq!(ask(&mut input, &mut output, 1).await?["type"], "ticket");

    stop_fixture(&home, &mut host).await?;
    for id in [2, 3] {
        assert_eq!(
            ask(&mut input, &mut output, id).await?,
            json!({"type":"error","id":id})
        );
        assert!(
            !home.join("runtime/endpoint.json").exists(),
            "bridge started an explicitly stopped host"
        );
    }
    let (mut host, same) = foreground(&home, &original.listen).await?;
    assert_eq!(same.server_id, original.server_id);
    assert_ne!(same.pid, original.pid);
    let ticket = ask(&mut input, &mut output, 4).await?;
    assert_eq!(ticket["type"], "ticket");
    desktop_login(
        &format!("ws://{}/ws", same.listen),
        ticket["ticket"].as_str().context("no ticket")?,
    )
    .await?;
    stop_fixture(&home, &mut host).await?;

    // Occupy the previous address briefly to force the ephemeral restart to move.
    let previous = std::net::TcpListener::bind(&same.listen)?;
    let (mut host, moved) = foreground(&home, "127.0.0.1:0").await?;
    drop(previous);
    assert_ne!(moved.listen, same.listen);
    assert_eq!(
        ask(&mut input, &mut output, 5).await?,
        json!({"type":"endpoint","id":5,
        "serverId":original.server_id,"listen":moved.listen,"pid":moved.pid})
    );
    let ticket = ask(&mut input, &mut output, 6).await?;
    assert_eq!(ticket["type"], "ticket");
    desktop_login(
        &format!("ws://{}/ws", moved.listen),
        ticket["ticket"].as_str().context("no ticket")?,
    )
    .await?;
    stop_fixture(&home, &mut host).await?;

    // Put a different real host identity at the selected home's published path.
    fs::rename(home.join("data"), fixture.path().join("saved-data"))?;
    let (mut substitute, impostor) = foreground(&home, &moved.listen).await?;
    assert_ne!(impostor.server_id, original.server_id);
    assert_eq!(
        ask(&mut input, &mut output, 7).await?,
        json!({"type":"error","id":7})
    );
    stop_fixture(&home, &mut substitute).await?;
    fs::rename(home.join("data"), fixture.path().join("substitute-data"))?;
    fs::rename(fixture.path().join("saved-data"), home.join("data"))?;

    let (mut host, restored) = foreground(&home, &moved.listen).await?;
    assert_eq!(restored.server_id, original.server_id);
    assert_eq!(ask(&mut input, &mut output, 8).await?["type"], "ticket");
    drop(input);
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await??;
    assert!(status.success());
    assert_eq!(read_endpoint(&home)?.pid, restored.pid);
    stop_fixture(&home, &mut host).await
}
