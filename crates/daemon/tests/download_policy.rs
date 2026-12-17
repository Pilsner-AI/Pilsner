//! An HTTP transfer must still be authorized when the browser redeems its grant.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

const REQUEST: &str = "file_download_token_request";
const PRIVATE: &str = "private fixture rule";
const BODY: &str = "fixture download contents";

#[derive(Default)]
struct Policy {
    denied: Mutex<Option<Value>>,
}

impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if method == REQUEST {
            ensure!(self.denied.lock().unwrap().as_ref() != Some(input), PRIVATE);
        }
        Ok(())
    }
}

async fn issue(client: &mut Client, cwd: &Path) -> Result<Value> {
    client
        .send_session(json!({
            "type":REQUEST, "cwd":cwd, "path":"notes.txt", "requestId":"file",
            "workspaceId":"untrusted-client-id"
        }))
        .await?;
    timeout(Duration::from_secs(15), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            if message["payload"]["requestId"] == "file" {
                assert_eq!(message["type"], "file_download_token_response");
                assert!(!message.to_string().contains(PRIVATE));
                return Ok(message["payload"].clone());
            }
        }
    })
    .await?
}

async fn redeem(listen: &str, ticket: &Value, expected: u16) -> Result<()> {
    let token = ticket["token"].as_str().context("missing download grant")?;
    let mut socket = TcpStream::connect(listen).await?;
    socket.write_all(format!(
        "GET /api/files/download?token={token} HTTP/1.1\r\nHost: {listen}\r\nConnection: close\r\n\r\n"
    ).as_bytes()).await?;
    let mut response = String::new();
    timeout(
        Duration::from_secs(10),
        socket.take(8192).read_to_string(&mut response),
    )
    .await??;
    assert!(response.starts_with(&format!("HTTP/1.1 {expected} ")));
    assert!(!response.contains(PRIVATE) && !response.contains(token));
    assert_eq!(response.contains(BODY), expected == 200);
    Ok(())
}

#[tokio::test]
async fn revoked_workspace_grant_is_spent_even_if_authority_returns() -> Result<()> {
    let root = tempfile::tempdir()?;
    let cwd = root.path().canonicalize()?.join("workspace");
    let home = root.path().join("home");
    init_home(&home)?;
    fs::create_dir(&cwd)?;
    fs::write(cwd.join("notes.txt"), BODY)?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(
            home.clone(),
            Some("127.0.0.1:0".into()),
            None,
            policy.clone(),
        ),
    )
    .await?;
    let listen = &daemon.endpoint.listen;
    let local = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(&format!("ws://{listen}/ws"), Auth::Local(local)).await?;
    let workspace = client
        .request("workspace.create", json!({"cwd":cwd}))
        .await?;
    let grant = issue(&mut client, &cwd).await?;
    *policy.denied.lock().unwrap() = Some(json!({
        "type":REQUEST, "workspaceId":workspace["id"], "cwd":cwd, "path":"notes.txt"
    }));
    let refusal = issue(&mut client, &cwd).await?;
    assert!(refusal["token"].is_null() && refusal["error"].is_string());
    redeem(listen, &grant, 403).await?;
    *policy.denied.lock().unwrap() = None;
    redeem(listen, &grant, 403).await?;
    redeem(listen, &issue(&mut client, &cwd).await?, 200).await?;
    daemon.stop(&mut client).await
}
