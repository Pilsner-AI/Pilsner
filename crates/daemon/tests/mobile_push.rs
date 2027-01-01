//! Wire registration lifecycle without any external delivery.
#![cfg(unix)]
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;
use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::access::{AccessPolicy, Origin};
use pilsner_daemon::{init_home, serve, serve_with_policy};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UnixListener},
    time::{sleep, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const A: &str = "fcm:synthetic-device-a";
const B: &str = "apns:b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0";
const NEW: &str = "fcm:synthetic-new-device-a";
const PHONE: &str = "fcm:disposable-password-device";
const FIRST_PASSWORD: &str = "disposable-fixture-password-one";
const SECOND_PASSWORD: &str = "disposable-fixture-password-two";

struct ScopedPolicy {
    cwd: PathBuf,
    deny_password_read: AtomicBool,
}

impl AccessPolicy for ScopedPolicy {
    fn authorize(&self, origin: Origin, _: Option<&str>, method: &str, args: &Value) -> Result<()> {
        ensure!(
            origin != Origin::Password
                || method != "workspace.get"
                || args["cwd"]
                    .as_str()
                    .is_none_or(|path| self.cwd != Path::new(path))
                || !self.deny_password_read.load(Ordering::Relaxed),
            "password login cannot access this workspace"
        );
        Ok(())
    }
}

struct Wire(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Wire {
    async fn open(url: &str, credential: &str, id: &str, client_type: &str) -> Result<Self> {
        Self::open_auth(
            url,
            json!({"kind":"localCredential","token":credential}),
            id,
            client_type,
        )
        .await
    }

    async fn open_auth(url: &str, auth: Value, id: &str, client_type: &str) -> Result<Self> {
        let mut wire = Self(connect_async(url).await?.0);
        let owner_mobile = client_type == "mobile" && auth["kind"] == "localCredential";
        wire.send(
            json!({"type":"hello","protocolVersion":1,"clientType":client_type,"clientId":id,
            "auth":auth}),
        )
        .await?;
        let status = wire.next().await?;
        assert_eq!(status["payload"]["status"], "server_info");
        assert_eq!(
            status["payload"]["features"].get("pilsnerWorkflowReviewPush"),
            owner_mobile.then_some(&Value::Bool(true))
        );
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
                    ![A, B, NEW, PHONE].iter().any(|token| text.contains(token)),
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
    let password_file = home.join("fixture-password");
    fs::write(&password_file, FIRST_PASSWORD)?;
    config["passwordFile"] = json!(password_file);
    let file = home.join("config.json");
    fs::write(&file, serde_json::to_vec(&config)?)?;
    let policy = Arc::new(ScopedPolicy {
        cwd: checkout.clone(),
        deny_password_read: AtomicBool::new(false),
    });
    let host = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", host.endpoint.listen);
    let credential = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut a = Wire::open(&url, &credential, "adapter-a", "mobile").await?;
    a.register("ExpoPushToken[retired]").await?;
    assert_eq!(
        a.expect("rpc_error", None).await?["payload"]["code"],
        "invalid_request"
    );
    a.unregister("ExpoPushToken[retired]").await?;
    a.register(A).await?; // Omitted preferences allow agent finished events.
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
    a.session(
        json!({"type":"session.events.set_subscription.request","requestId":"alerts",
        "events":["agent_attention_required","terminal_attention_required"],"notifications":true}),
    )
    .await?;
    a.expect("session.events.set_subscription.response", Some("alerts"))
        .await?;
    let heartbeat = |visible| {
        json!({"type":"client_heartbeat","deviceType":"mobile",
        "appVisible":visible,"lastActivityAt":chrono::Utc::now().to_rfc3339()})
    };
    a.session(heartbeat(true)).await?;
    a.barrier().await?;
    finish(&mut client, "foreground watch handles the event").await?;
    assert!(
        timeout(Duration::from_millis(400), adapter.accept())
            .await
            .is_err()
    );
    a.session(heartbeat(false)).await?;
    a.barrier().await?;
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
    // A live owner edit must discard queued work even when immediately re-enabled.
    finish(&mut client, "will be canceled").await?;
    let pending = || {
        pilsner_storage::Store::read_snapshot(&home.join("data/pilsner.db"), |db| {
            db.mobile_push_status(chrono::Utc::now().timestamp_millis())
        })
    };
    timeout(Duration::from_secs(4), async {
        while pending().unwrap()["pending"] != 1 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    control
        .session(
            json!({"type":"set_daemon_config_request","requestId":"retired",
        "config":{"mobilePush":{"mode":"expo"}}}),
        )
        .await?;
    let retired = control.expect("rpc_error", Some("retired")).await?;
    assert_eq!(retired["payload"]["code"], "invalid_request");
    for mode in ["off", "socket"] {
        control
            .session(json!({"type":"set_daemon_config_request","requestId":mode,
            "config":{"mobilePush":{"mode":mode}}}))
            .await?;
        let reply = control
            .expect("set_daemon_config_response", Some(mode))
            .await?;
        let push = &reply["payload"]["config"]["mobilePush"];
        assert_eq!(push["mode"], mode);
        assert_eq!(push["status"]["pending"], 0);
        assert_eq!(push["status"]["devices"], 2);
        assert_eq!(push["status"]["handedOff"], 1);
    }
    assert!(
        timeout(Duration::from_millis(2200), adapter.accept())
            .await
            .is_err()
    );
    let open_phone = |password| {
        Wire::open_auth(
            &url,
            json!({"kind":"password","password":password}),
            "password-phone",
            "mobile",
        )
    };
    let mut phone = open_phone(FIRST_PASSWORD).await?;
    phone
        .session(json!({"type":"register_push_token","token":PHONE,
        "preferences":{"events":{"workflowReview":true}}}))
        .await?;
    assert_eq!(
        phone.expect("rpc_error", None).await?["payload"]["code"],
        "forbidden"
    );
    phone.register(PHONE).await?;
    phone.barrier().await?;
    drop(phone); // An offline phone still has a lease under its original login.
    drop(adapter);
    fs::remove_file(&socket)?;
    finish(&mut client, "queued under original password").await?;
    timeout(Duration::from_secs(6), async {
        while pending().unwrap()["lastError"] != "adapter_unavailable" {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    // Change the private source without an RPC or another login. A retry must
    // prove the phone's own admission again, and still reach the local owner.
    fs::write(&password_file, SECOND_PASSWORD)?;
    let adapter = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    let handoff = async || -> Result<Value> {
        let (stream, _) = timeout(Duration::from_secs(6), adapter.accept()).await??;
        let mut payload = Vec::new();
        timeout(
            Duration::from_secs(2),
            stream.take(320 * 1024).read_to_end(&mut payload),
        )
        .await??;
        Ok(serde_json::from_slice(&payload)?)
    };
    assert_eq!(handoff().await?["tokens"], json!([A]));
    let mut phone = open_phone(SECOND_PASSWORD).await?;
    phone.register(PHONE).await?;
    phone.barrier().await?;
    drop(phone);
    finish(&mut client, "fresh admission").await?;
    let delivery = handoff().await?;
    let tokens = delivery["tokens"]
        .as_array()
        .context("missing adapter tokens")?;
    assert_eq!(tokens.len(), 2);
    assert!(tokens.contains(&json!(A)) && tokens.contains(&json!(PHONE)));

    drop(adapter);
    fs::remove_file(&socket)?;
    finish(&mut client, "queued under allowed scope").await?;
    timeout(Duration::from_secs(6), async {
        while pending().unwrap()["lastError"] != "adapter_unavailable" {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    policy.deny_password_read.store(true, Ordering::Relaxed);
    let adapter = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    let (stream, _) = timeout(Duration::from_secs(6), adapter.accept()).await??;
    let mut payload = Vec::new();
    timeout(
        Duration::from_secs(2),
        stream.take(320 * 1024).read_to_end(&mut payload),
    )
    .await??;
    assert_eq!(
        serde_json::from_slice::<Value>(&payload)?["tokens"],
        json!([A])
    );
    let receipt_socket = home.join("identity/mobile-push-v2.sock");
    let listener = UnixListener::bind(&receipt_socket)?;
    fs::set_permissions(&receipt_socket, fs::Permissions::from_mode(0o600))?;
    for (request, patch) in [
        ("receipts", json!({"mode":"socket","providerReceipts":true})),
        ("legacy", json!({"mode":"socket"})),
    ] {
        control
            .session(
                json!({"type":"set_daemon_config_request","requestId":request,
            "config":{"mobilePush":patch}}),
            )
            .await?;
        let reply = control
            .expect("set_daemon_config_response", Some(request))
            .await?;
        assert_eq!(
            reply["payload"]["config"]["mobilePush"]["providerReceipts"],
            true
        );
    }
    finish(&mut client, "private title not sent to the adapter").await?;
    let mut id = None;
    for attempt in 1..=2 {
        let (mut stream, _) = timeout(Duration::from_secs(8), listener.accept()).await??;
        let mut bytes = Vec::new();
        timeout(
            Duration::from_secs(2),
            (&mut stream).take(1024).read_to_end(&mut bytes),
        )
        .await??;
        let request: Value = serde_json::from_slice(&bytes)?;
        let delivery = id.get_or_insert_with(|| request["deliveryId"].clone());
        assert!(delivery.as_str().is_some_and(|s| s.starts_with("push_")));
        assert_eq!(
            request,
            json!({"version":2,"deliveryId":delivery,"attempt":attempt,
            "tokens":[A],"title":"Pilsner","body":"Open Pilsner to view activity."})
        );
        // A stale rejection cannot unregister a current device or acknowledge the claim.
        let outcome = if attempt == 1 {
            "invalid_device"
        } else {
            "accepted"
        };
        let ack = json!({"version":2, "deliveryId":delivery,
            "attempt":if attempt == 1 { 9 } else { attempt }, "outcome":outcome});
        stream.write_all(format!("{ack}\n").as_bytes()).await?;
        stream.shutdown().await?;
    }
    timeout(Duration::from_secs(4), async {
        while pending().unwrap()["accepted"] != 1 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(pending()?["devices"], 3);
    assert!(
        timeout(Duration::from_millis(200), adapter.accept())
            .await
            .is_err()
    );
    drop((a, b, revoked, control));
    host.stop(&mut client).await?;
    Ok(())
}

#[tokio::test]
async fn workflow_alerts_require_an_opted_in_owner_and_a_visible_run() -> Result<()> {
    struct Policy;
    impl AccessPolicy for Policy {
        fn authorize(&self, _: Origin, _: Option<&str>, method: &str, args: &Value) -> Result<()> {
            ensure!(
                method != "workspace.swarm.inspect.request" || args["swarmId"] != "restricted",
                "run is restricted"
            );
            Ok(())
        }
    }
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let checkout = temp.path().join("checkout");
    fs::create_dir(&checkout)?;
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","relayEnabled":false,"mobilePushDelivery":true,
            "providers":{"codex":{"disabled":true},"claude":{"disabled":true},"copilot":{"disabled":true},
                "omp":{"disabled":true},"opencode":{"disabled":true},"pi":{"disabled":true}}
        }))?,
    )?;
    let host = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, Arc::new(Policy)),
    )
    .await?;
    let credential = fs::read_to_string(home.join("runtime/local-credential"))?;
    let url = format!("ws://{}/ws", host.endpoint.listen);
    let mut legacy = Wire::open(&url, &credential, "legacy", "mobile").await?;
    legacy.register(B).await?;
    legacy.barrier().await?;
    let mut phone = Wire::open(&url, &credential, "reviewer", "mobile").await?;
    phone
        .session(json!({"type":"register_push_token","token":A,
        "preferences":{"events":{"workflowReview":true}}}))
        .await?;
    phone.barrier().await?;
    drop((phone, legacy));
    let mut operator = Wire::open(&url, &credential, "operator", "cli").await?;
    let mut client = Client::connect(&url, Auth::Local(credential)).await?;
    let workspace = client
        .request("workspace.create", json!({"cwd":checkout}))
        .await?;
    let socket = home.join("identity/mobile-push.sock");
    let adapter = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    for swarm in ["restricted", "visible"] {
        operator.session(json!({"type":"workspace.swarm.create.request","requestId":swarm,
            "definition":{"id":swarm,"workspaceId":workspace["id"],"ownerId":"fixture","title":"Private project",
                "createdAt":"client","updatedAt":"client","nodes":[
                {"id":"gate","kind":"approval","title":"Private decision","riskClass":"r0","maxAttempts":1},
                {"id":"other","kind":"approval","title":"Another decision","riskClass":"r0","maxAttempts":1}]}})).await?;
        operator
            .expect("workspace.swarm.create.response", Some(swarm))
            .await?;
        operator
            .session(
                json!({"type":"workspace.swarm.control.request","requestId":swarm,
            "action":"run","swarmId":swarm,"expectedPolicyRevision":1}),
            )
            .await?;
        operator
            .expect("workspace.swarm.control.response", Some(swarm))
            .await?;
    }
    operator
        .session(json!({"type":"workspace.workflow.attention.request","requestId":"inbox"}))
        .await?;
    let reviews = operator
        .expect("workspace.workflow.attention.response", Some("inbox"))
        .await?;
    let rows = reviews["payload"]["items"]
        .as_array()
        .context("missing inbox")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["subjectId"], "visible");
    assert_eq!(rows[0]["count"], 2);
    let (stream, _) = timeout(Duration::from_secs(9), adapter.accept()).await??;
    let mut bytes = Vec::new();
    timeout(
        Duration::from_secs(2),
        stream.take(1024).read_to_end(&mut bytes),
    )
    .await??;
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({
            "version":1,"tokens":[A],"title":"Pilsner","body":"Open Pilsner to view activity."
        })
    );
    timeout(Duration::from_secs(6), async {
        loop {
            let status =
                pilsner_storage::Store::read_snapshot(&home.join("data/pilsner.db"), |db| {
                    db.mobile_push_status(chrono::Utc::now().timestamp_millis())
                })?;
            if status["pending"] == 0 {
                assert_eq!(status["handedOff"], 1);
                assert_eq!(status["failed"], 0);
                return Ok::<(), anyhow::Error>(());
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    drop(operator);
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
