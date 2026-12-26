//! Real loopback daemon with a disposable updater that never accesses the network.
#![cfg(unix)]
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{init_home, serve};
use serde_json::{Value, json};
use std::{fs, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const SUB: &str = "provider.installation.update.subscribe.request";
const SNAP: &str = "provider.installation.update.subscribe.response";
const START: &str = "provider.installation.update.request";
const STARTED: &str = "provider.installation.update.response";
const INSPECT: &str = "provider.installation.inspect.request";
const INSPECTED: &str = "provider.installation.inspect.response";
const CHECK: &str = "provider.installation.check_updates.request";
const CHECKED: &str = "provider.installation.check_updates.response";
const PROGRESS: &str = "provider.installation.update.progress";
const CLEARED: &str = "provider.installation.update.cleared";

struct Wire(WebSocketStream<MaybeTlsStream<TcpStream>>);
impl Wire {
    async fn open(url: &str, auth: Value, id: &str) -> Result<Self> {
        let mut socket = Self(connect_async(url).await?.0);
        socket
            .send(
                json!({"type":"hello","protocolVersion":1,"clientType":"cli","clientId":id,
            "auth":auth,"capabilities":{"owned_subscriptions":true}}),
            )
            .await?;
        let (kind, info) = socket.recv().await?;
        assert_eq!(kind, "status");
        assert_eq!(info["features"]["providerInstallation"], true);
        Ok(socket)
    }

    async fn send(&mut self, frame: Value) -> Result<()> {
        self.0.send(Message::text(frame.to_string())).await?;
        Ok(())
    }

    async fn request(&mut self, message: Value) -> Result<()> {
        self.send(json!({"type":"session","message":message})).await
    }

    async fn recv(&mut self) -> Result<(String, Value)> {
        timeout(Duration::from_secs(10), async {
            while let Some(frame) = self.0.next().await {
                if let Message::Text(text) = frame? {
                    let frame: Value = serde_json::from_str(&text)?;
                    if frame["type"] == "session" {
                        let kind = frame["message"]["type"]
                            .as_str()
                            .context("missing message type")?;
                        if kind.starts_with("provider.installation.")
                            && let Some(path) =
                                std::env::var_os("PILSNER_PROVIDER_INSTALL_WIRE_CAPTURE")
                        {
                            use std::io::Write;
                            let mut capture = fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(path)?;
                            writeln!(capture, "{text}")?;
                        }
                        return Ok((kind.into(), frame["message"]["payload"].clone()));
                    }
                }
            }
            anyhow::bail!("socket closed")
        })
        .await
        .context("waiting for provider installation frame")?
    }

    async fn expect(&mut self, kind: &str, id: Option<&str>) -> Result<Value> {
        loop {
            let (typ, payload) = self.recv().await?;
            if typ == kind && id.is_none_or(|id| payload["requestId"] == id) {
                return Ok(payload);
            }
            ensure!(
                !matches!(typ.as_str(), "error" | "rpc_error"),
                "unexpected protocol error"
            );
        }
    }

    async fn exchange(&mut self, req: &str, reply: &str, id: &str, refresh: bool) -> Result<Value> {
        self.request(json!({"type":req,"provider":"codex","requestId":id,"refresh":refresh}))
            .await?;
        self.expect(reply, Some(id)).await
    }
}

#[tokio::test]
async fn installed_provider_updates_follow_owned_snapshot_delta_clear_contract() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let script = temp.path().join("fake-vendor-update");
    let gate = temp.path().join("proceed");
    let successful = temp.path().join("succeeded");
    let launches = temp.path().join("launches");
    fs::write(
        &script,
        r#"
printf 'launch\n' >> "$3"
printf 'streamed stdout\n'
while [ ! -f "$1" ]; do /bin/sleep 0.02; done
printf 'streamed stderr\n' >&2
[ -f "$2" ]
"#,
    )?;
    init_home(&home)?;
    let password_file = temp.path().join("password");
    let password = uuid::Uuid::new_v4().to_string();
    fs::write(&password_file, &password)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","relayEnabled":false,"passwordFile":password_file,
            "providers":{"codex":{"command":"/bin/sh","probe":false,
                "updateCommand":{"program":"/bin/sh","args":[script,gate,successful,launches]}},
                "claude":{"disabled":true},"copilot":{"disabled":true},"omp":{"disabled":true},
                "opencode":{"disabled":true},"pi":{"disabled":true},
            },
        }))?,
    )?;
    let host = DaemonFixture::start(&home, serve(home.clone(), None, None)).await?;
    let credential = fs::read_to_string(home.join("runtime/local-credential"))?;
    let auth = json!({"kind":"localCredential","token":credential});
    let url = format!("ws://{}/ws", host.endpoint.listen);
    let mut owner = Wire::open(&url, auth.clone(), "owner").await?;
    let before = owner.exchange(SUB, SNAP, "observe", false).await?;
    let sub = before["subscriptionId"]
        .as_str()
        .context("observer has no owned subscription")?;
    assert!(before["update"].is_null());
    let mut visitor = Wire::open(
        &url,
        json!({"kind":"password","password":password}),
        "visitor",
    )
    .await?;
    assert_eq!(
        visitor
            .exchange(INSPECT, INSPECTED, "inspect", false)
            .await?["installation"]["canUpdate"],
        false
    );
    assert!(visitor.exchange(START, STARTED, "denied", false).await?["error"].is_string());
    assert!(!launches.exists());
    assert_eq!(
        owner.exchange(INSPECT, INSPECTED, "inspect", false).await?["installation"]["canUpdate"],
        true
    );

    let mut starter = Wire::open(&url, auth.clone(), "starter").await?;
    let update = starter.exchange(START, STARTED, "start", false).await?;
    let op = update["update"]["operation"]["id"]
        .as_str()
        .context("missing operation")?;
    assert_eq!(update["update"]["operation"]["status"], "running");
    let started = owner.expect(PROGRESS, None).await?;
    assert_eq!(started["subscriptionId"], sub);
    assert_eq!(started["operation"], update["update"]["operation"]);
    assert_eq!(started["output"], json!([]));
    let stdout = owner.expect(PROGRESS, None).await?;
    assert_eq!(
        stdout["output"],
        json!([{"type":"stdout","text":"streamed stdout\n"}])
    );
    drop(starter);

    let mut reconnect = Wire::open(&url, auth.clone(), "reconnect").await?;
    let catch_up = reconnect.exchange(SUB, SNAP, "catch-up", false).await?;
    let new_sub = catch_up["subscriptionId"]
        .as_str()
        .context("missing new subscription")?;
    assert_ne!(new_sub, sub);
    assert_eq!(catch_up["update"]["output"], stdout["output"]);
    let repeated = reconnect.exchange(START, STARTED, "same", false).await?;
    assert_eq!(repeated["update"]["operation"]["id"], op);
    assert_eq!(fs::read_to_string(&launches)?, "launch\n");
    owner.request(json!({"type":"subscription.release.request","subscriptionId":sub,"requestId":"release"})).await?;
    owner
        .expect("subscription.release.response", Some("release"))
        .await?;
    fs::write(&gate, "")?;

    let mut tail = Vec::new();
    loop {
        let progress = reconnect.expect(PROGRESS, None).await?;
        assert_eq!(progress["subscriptionId"], new_sub);
        assert_eq!(progress["operation"]["id"], op);
        tail.extend(
            progress["output"]
                .as_array()
                .context("missing delta")?
                .iter()
                .cloned(),
        );
        if progress["operation"]["status"] == "failed" {
            assert!(progress["operation"]["finishedAt"].is_string());
            assert!(progress["operation"]["message"].is_string());
            break;
        }
    }
    assert_eq!(tail, [json!({"type":"stderr","text":"streamed stderr\n"})]);
    assert!(
        timeout(Duration::from_millis(150), owner.recv())
            .await
            .is_err()
    );
    let failed = owner.exchange(SUB, SNAP, "failure-retained", false).await?;
    assert_eq!(failed["update"]["operation"]["id"], op);
    assert_eq!(failed["update"]["output"].as_array().map(Vec::len), Some(2));
    assert!(owner.exchange(CHECK, CHECKED, "refresh", true).await?["error"].is_null());
    let cleared = reconnect.expect(CLEARED, None).await?;
    assert_eq!(
        cleared,
        json!({"subscriptionId":new_sub,"provider":"codex","operationId":op})
    );
    assert!(owner.exchange(SUB, SNAP, "cleared", false).await?["update"].is_null());

    fs::write(&successful, "")?;
    reconnect.exchange(START, STARTED, "retry", false).await?;
    let success = loop {
        let progress = reconnect.expect(PROGRESS, None).await?;
        if progress["operation"]["status"] == "succeeded" {
            break progress;
        }
    };
    assert_ne!(success["operation"]["id"], op);
    assert_eq!(fs::read_to_string(&launches)?, "launch\nlaunch\n");
    assert!(
        owner
            .exchange(INSPECT, INSPECTED, "keep-success", true)
            .await?["error"]
            .is_null()
    );
    let latest = owner.exchange(SUB, SNAP, "success-retained", false).await?;
    assert_eq!(latest["update"]["operation"], success["operation"]);
    drop((owner, reconnect, visitor));
    let mut client = Client::connect(&url, Auth::Local(credential)).await?;
    host.stop(&mut client).await?;
    Ok(())
}
