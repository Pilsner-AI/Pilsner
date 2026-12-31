#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_domain::id;
use pilsner_host_links::{Owner, PairingReview, Registry, Scope};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const REVIEW: &str = "daemon.interact_pairing.review.request";
const CREATE: &str = "daemon.interact_pairing.create.request";
const OBSERVE: &str = "daemon.get_pairing_offer.request";
const PASSWORD: &str = "synthetic-interact-pairing-password";

#[derive(Default)]
struct Policy(AtomicBool);
impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, kind: &str, input: &Value) -> Result<()> {
        if kind == CREATE && input["scope"] == "interact" {
            ensure!(
                !self.0.load(Ordering::Relaxed),
                "fixture denied Interact issuance"
            );
            ensure!(input["relayOrigin"].is_string() && input["serverId"].is_string());
        }
        Ok(())
    }
}

async fn call(client: &mut Client, kind: &str, mut fields: Value) -> Result<Value> {
    let request_id = id("request");
    fields["type"] = json!(kind);
    fields["requestId"] = json!(request_id);
    client.send_session(fields).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = client.recv().await?;
            let message = &response["message"];
            if message["payload"]["requestId"] == request_id {
                return Ok(message.clone());
            }
        }
    })
    .await?
}

fn payload(frame: &Value, kind: &str) -> Value {
    assert_eq!(frame["type"], kind.replace(".request", ".response"));
    frame["payload"].clone()
}

fn denied(frame: Value) {
    assert_eq!(frame["type"], "rpc_error");
    assert!(frame["payload"].get("invitation").is_none());
}

async fn review(client: &mut Client, server: &str) -> Result<Value> {
    let data = payload(
        &call(
            client,
            REVIEW,
            json!({"scope":"interact","serverId":server}),
        )
        .await?,
        REVIEW,
    );
    assert_eq!(data["scope"], "interact");
    assert_eq!(data["serverId"], server);
    assert_eq!(data["expiresInMs"], 120_000);
    assert!(data.get("invitation").is_none());
    Ok(json!({"scope":"interact","serverId":server,"reviewId":data["reviewId"]}))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interact_issuance_requires_a_live_review_on_the_owner_socket() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("host");
    init_home(&home)?;
    let password_file = tmp.path().join("password");
    fs::write(&password_file, PASSWORD)?;
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let relay_url = format!("ws://{}", relay.local_addr()?);
    let relay_task = tokio::spawn(async move { axum::serve(relay, pilsner_relay::relay()).await });
    fs::write(
        home.join("config.json"),
        json!({
            "listen":"127.0.0.1:0","relayUrl":relay_url,"passwordFile":password_file,
            "providers":{"codex":{"probe":false}},
        })
        .to_string(),
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token.clone())).await?;
    let server = owner.info["serverId"].as_str().unwrap().to_owned();
    assert_eq!(owner.info["features"]["pilsnerInteractPairing"], true);
    let issuer = Owner::open(&home.join("identities/links"), &server)?;
    let request = json!({"scope":"interact","serverId":server,"reviewId":"unreviewed"});
    denied(call(&mut owner, CREATE, request).await?);
    denied(
        call(
            &mut owner,
            REVIEW,
            json!({"scope":"observe","serverId":server}),
        )
        .await?,
    );
    denied(
        call(
            &mut owner,
            REVIEW,
            json!({"scope":"interact","serverId":"wrong-host"}),
        )
        .await?,
    );
    let reviewed = review(&mut owner, &server).await?;

    let mut other = Client::connect(&url, Auth::Local(token)).await?;
    denied(call(&mut other, CREATE, reviewed.clone()).await?);
    let mut viewer = Client::connect(&url, Auth::Password(PASSWORD.into())).await?;
    assert_ne!(viewer.info["features"]["pilsnerInteractPairing"], true);
    denied(
        call(
            &mut viewer,
            REVIEW,
            json!({"scope":"interact","serverId":server}),
        )
        .await?,
    );
    denied(call(&mut viewer, CREATE, reviewed.clone()).await?);
    policy.0.store(true, Ordering::Relaxed);
    denied(call(&mut owner, CREATE, reviewed).await?);
    policy.0.store(false, Ordering::Relaxed);
    assert!(issuer.devices()?.is_empty());
    let registry = rusqlite::Connection::open_with_flags(
        home.join("identities/links/owner.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let invitations: i64 =
        registry.query_row("SELECT count(*) FROM invites", [], |row| row.get(0))?;
    assert_eq!(
        invitations, 0,
        "review and failed requests must not mint a code"
    );
    drop(registry);

    #[cfg(unix)]
    {
        let stale = review(&mut owner, &server).await?;
        for enabled in [false, true] {
            let changed = call(
                &mut other,
                "set_daemon_config_request",
                json!({"config":{"relay":{"enabled":enabled}}}),
            )
            .await?;
            assert!(changed["payload"]["error"].is_null());
            if !enabled {
                denied(call(&mut owner, CREATE, stale.clone()).await?);
            }
        }
        denied(call(&mut owner, CREATE, stale).await?);
    }

    let reviewed = review(&mut owner, &server).await?;
    let issued = payload(&call(&mut owner, CREATE, reviewed.clone()).await?, CREATE);
    assert_eq!(issued["scope"], "interact");
    assert_eq!(issued["expiresInMs"], 600_000);
    assert_eq!(issued["reviewId"], reviewed["reviewId"]);
    let invite = issued["invitation"].as_str().unwrap();
    let parsed = PairingReview::parse(invite)?;
    assert_eq!(parsed.server_id(), server);
    denied(call(&mut owner, CREATE, reviewed).await?);
    let legacy = payload(&call(&mut owner, OBSERVE, json!({})).await?, OBSERVE);
    let observe_token = legacy["url"].as_str().unwrap();
    let registry = Registry::open(&tmp.path().join("observe"))?;
    let standard = registry.pair(observe_token, "Observe fixture").await?;
    assert_eq!(standard.scope, Scope::Observe);
    // Rotation requests the existing scope; an Interact invitation must not be redeemed as Observe.
    assert!(
        registry
            .rotate_connection(&server, invite, "Wrong scope fixture")
            .await
            .is_err()
    );
    let recipient = Registry::open(&tmp.path().join("interact"))?;
    let interact = recipient.pair(invite, "Interact fixture").await?;
    assert_eq!(interact.scope, Scope::Interact);
    assert!(issuer.active_with_scope(&interact.device_id, Scope::Interact)?);
    let replay = Registry::open(&tmp.path().join("replay"))?;
    assert!(replay.pair(invite, "Replay fixture").await.is_err());
    daemon.stop(&mut owner).await?;
    relay_task.abort();
    Ok(())
}
