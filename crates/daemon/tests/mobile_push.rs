//! Wire registration lifecycle without any external delivery.
#![cfg(unix)]
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;
use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{init_home, serve};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
use tokio::{
    io::AsyncReadExt,
    net::{TcpStream, UnixListener},
    time::{sleep, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const A: &str = "ExpoPushToken[synthetic-device-a]";
const B: &str = "ExponentPushToken[synthetic-device-b]";
const NEW: &str = "ExpoPushToken[synthetic-new-device-a]";

struct Wire(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Wire {
    async fn open(url: &str, credential: &str, id: &str, client_type: &str) -> Result<Self> {
        let mut wire = Self(connect_async(url).await?.0);
        wire.send(
            json!({"type":"hello","protocolVersion":1,"clientType":client_type,"clientId":id,
            "auth":{"kind":"localCredential","token":credential}}),
        )
        .await?;
        let status = wire.next().await?;
        assert_eq!(status["payload"]["status"], "server_info");
        for feature in ["pushNotificationPreferences", "pushTokenRevocation"] {
            assert_eq!(
                status["payload"]["features"].get(feature),
                (client_type == "mobile").then_some(&Value::Bool(true))
            );
        }
        Ok(wire)
    }

    async fn send(&mut self, value: Value) -> Result<()> {
        self.0.send(Message::text(value.to_string())).await?;
        Ok(())
    }

    async fn session(&mut self, value: Value) -> Result<()> {
        self.send(json!({"type":"session","message":value})).await
    }

    async fn next(&mut self) -> Result<Value> {
        timeout(Duration::from_secs(10), async {
            while let Some(frame) = self.0.next().await {
                let Message::Text(text) = frame? else {
                    continue;
                };
                ensure!(
                    ![A, B, NEW].iter().any(|token| text.contains(token)),
                    "push token leaked"
                );
                let frame: Value = serde_json::from_str(&text)?;
                if frame["type"] == "session" {
                    return Ok(frame["message"].clone());
                }
            }
            anyhow::bail!("socket closed")
        })
        .await?
    }

    async fn expect(&mut self, kind: &str, id: Option<&str>) -> Result<Value> {
        for _ in 0..16 {
            let message = self
                .next()
                .await
                .with_context(|| format!("waiting for {kind}"))?;
            if message["type"] == kind && id.is_none_or(|id| message["payload"]["requestId"] == id)
            {
                return Ok(message);
            }
            ensure!(
                message["type"] != "error",
                "unexpected mobile push wire error"
            );
        }
        anyhow::bail!("missing expected mobile wire response")
    }

    async fn register(&mut self, token: &str) -> Result<()> {
        self.session(json!({"type":"register_push_token","token":token}))
            .await
    }

    async fn unregister(&mut self, token: &str) -> Result<()> {
        self.session(json!({"type":"push.unregister.request","token":token,"requestId":"remove"}))
            .await?;
        assert_eq!(
            self.expect("push.unregister.response", Some("remove"))
                .await?,
            json!({"type":"push.unregister.response","payload":{"requestId":"remove"}})
        );
        Ok(())
    }

    async fn barrier(&mut self) -> Result<()> {
        self.session(json!({"type":"ping","requestId":"barrier"}))
            .await?;
        self.expect("pong", Some("barrier")).await?;
        Ok(())
    }
}

#[tokio::test]
async fn local_adapter_receives_only_opted_in_generic_alerts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let checkout = temp.path().join("checkout");
    fs::create_dir(&checkout)?;
    init_home(&home)?;
    let producer = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/provider_children_fixture.py")
        .canonicalize()?;
    let mut config = json!({
        "listen":"127.0.0.1:0","relayEnabled":false,"providers":{
            "codex":{"command":"python3","args":["-B", producer],"probe":false},
            "claude":{"disabled":true},"copilot":{"disabled":true},"omp":{"disabled":true},
            "opencode":{"disabled":true},"pi":{"disabled":true},
        },
    });
    let file = home.join("config.json");
    fs::write(&file, serde_json::to_vec(&config)?)?;
    let host = DaemonFixture::start(&home, serve(home.clone(), None, None)).await?;
    let url = format!("ws://{}/ws", host.endpoint.listen);
    let credential = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut a = Wire::open(&url, &credential, "adapter-a", "mobile").await?;
    a.register(A).await?; // Legacy registrations include agent finished events.
    a.barrier().await?;
    let mut b = Wire::open(&url, &credential, "adapter-b", "mobile").await?;
    b.session(json!({"type":"register_push_token","token":B,"preferences":{}}))
        .await?; // Explicit defaults exclude agent finished events.
    b.barrier().await?;
    let mut revoked = Wire::open(&url, &credential, "adapter-revoked", "mobile").await?;
    revoked
        .session(json!({"type":"register_push_token","token":NEW,
            "preferences":{"events":{"agentFinished":true}}}))
        .await?;
    revoked.unregister(NEW).await?;

    let socket = home.join("identity/mobile-push.sock");
    let adapter = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    let mut control = Wire::open(&url, &credential, "adapter-control", "cli").await?;
    let mut client = Client::connect(&url, Auth::Local(credential)).await?;
    let workspace = client
        .request("workspace.create", json!({"cwd":checkout}))
        .await?;
    let finish = async |client: &mut Client, title: &str| -> Result<()> {
        let agent = client
            .request(
                "agent.create",
                json!({"title":title,"workspaceId":workspace["id"],"provider":"codex"}),
            )
            .await?;
        client
            .request(
                "agent.send",
                json!({"id":agent["id"],"prompt":"Discover children"}),
            )
            .await?;
        let id = agent["id"].as_str().context("missing fixture agent")?;
        timeout(Duration::from_secs(10), async {
            loop {
                let db = home.join("data/pilsner.db");
                if pilsner_storage::Store::read_snapshot(&db, |store| store.agent(id))?
                    .attention_reason
                    .as_deref()
                    == Some("finished")
                {
                    return Ok(());
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .context("synthetic provider did not finish")?
    };
    finish(&mut client, "disabled private name").await?;
    assert!(
        timeout(Duration::from_millis(250), adapter.accept())
            .await
            .is_err()
    );

    config["mobilePushDelivery"] = json!(true);
    fs::write(&file, serde_json::to_vec(&config)?)?;
    control
        .session(json!({"type":"daemon.config.reload.request","requestId":"enable"}))
        .await?;
    let reply = control
        .expect("daemon.config.reload.response", Some("enable"))
        .await?;
    assert_eq!(
        reply["payload"]["appliedPaths"],
        json!(["mobilePushDelivery"])
    );
    finish(&mut client, "enabled private name").await?;
    let (stream, _) = timeout(Duration::from_secs(5), adapter.accept())
        .await
        .context("local adapter received no handoff")??;
    let mut payload = Vec::new();
    timeout(
        Duration::from_secs(2),
        stream.take(320 * 1024).read_to_end(&mut payload),
    )
    .await??;
    assert_eq!(
        serde_json::from_slice::<Value>(&payload)?,
        json!({"version":1,"tokens":[A],"title":"Pilsner","body":"Open Pilsner to view activity."})
    );
    drop((a, b, revoked, control));
    host.stop(&mut client).await?;
    Ok(())
}

#[tokio::test]
async fn mobile_registration_checks_token_possession_across_reconnect_and_devices() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{
                "codex":{"disabled":true},"claude":{"disabled":true},"copilot":{"disabled":true},
                "omp":{"disabled":true},"opencode":{"disabled":true},"pi":{"disabled":true},
            },
        }))?,
    )?;
    let host = DaemonFixture::start(&home, serve(home.clone(), None, None)).await?;
    let credential = fs::read_to_string(home.join("runtime/local-credential"))?;
    let url = format!("ws://{}/ws", host.endpoint.listen);
    let mut browser = Wire::open(&url, &credential, "phone-a", "browser").await?;
    browser.register(A).await?;
    browser.expect("rpc_error", None).await?;
    drop(browser);
    let mut a = Wire::open(&url, &credential, "phone-a", "mobile").await?;
    a.register(A).await?;
    a.session(json!({"type":"register_push_token","token":A,
        "preferences":{"enabled":false,"events":{"terminalFinished":true}}}))
        .await?;
    a.barrier().await?;
    drop(a);
    let mut b = Wire::open(&url, &credential, "phone-b", "mobile").await?;
    b.register(A).await?;
    b.expect("rpc_error", None).await?;
    b.register(B).await?;
    b.unregister(A).await?;
    let mut a = Wire::open(&url, &credential, "phone-a", "mobile").await?;
    // A caller-supplied clientId does not prove an earlier registration.
    a.register(NEW).await?;
    a.expect("rpc_error", None).await?;
    a.register(A).await?;
    a.register(NEW).await?;
    a.barrier().await?;
    let local = pilsner_daemon::mobile_push::load_local_registrations(&home)?;
    assert_eq!(local.len(), 2);
    assert!(local.iter().any(|item| {
        item.token() == NEW
            && item
                .preferences()
                .is_some_and(|prefs| prefs["enabled"] == false)
    }));
    assert!(local.iter().any(|item| item.token() == B));
    assert!(local.iter().all(|item| item.token() != A));
    a.unregister(A).await?;
    b.unregister(NEW).await?;
    a.unregister(NEW).await?;
    a.unregister(NEW).await?;
    drop(b);
    let mut b = Wire::open(&url, &credential, "phone-b", "mobile").await?;
    b.register(NEW).await?;
    b.expect("rpc_error", None).await?; // B must still prove its own active token.
    b.register(B).await?;
    b.barrier().await?;
    drop(a);
    drop(b);
    let mut client = Client::connect(&url, Auth::Local(credential)).await?;
    host.stop(&mut client).await?;
    let snapshot = temp.path().join("snapshot.db");
    pilsner_storage::Store::open(&home.join("data/pilsner.db"))?.backup(&snapshot)?;
    let raw = fs::read(&snapshot)?;
    assert!([A, B, NEW].iter().all(|token| {
        !raw.windows(token.len())
            .any(|part| part == token.as_bytes())
    }));
    let restored = temp.path().join("restored");
    fs::create_dir_all(restored.join("data"))?;
    pilsner_storage::Store::copy_host(&snapshot, &restored.join("data/pilsner.db"))?;
    assert!(pilsner_daemon::mobile_push::load_local_registrations(&restored).is_err());
    let identity =
        pilsner_hub_connector::private::directory(&restored.join("identity"), true)?.unwrap();
    let origin = pilsner_hub_connector::private::directory(&home.join("identity"), false)?.unwrap();
    let key = zeroize::Zeroizing::new(
        pilsner_hub_connector::private::read(&origin, "mobile-push-key.json")?.unwrap(),
    );
    let key = zeroize::Zeroizing::new(serde_json::from_slice::<[u8; 32]>(&key)?);
    pilsner_hub_connector::private::write(&identity, "mobile-push-key.json", &*key)?;
    let registrations = pilsner_daemon::mobile_push::load_local_registrations(&restored)?;
    assert_eq!(registrations.len(), 1);
    assert!(registrations[0].token() == B);
    Ok(())
}
