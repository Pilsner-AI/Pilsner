#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_host_links::{Operation, Owner, Registry, RelayEndpoint, Scope};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct Policy {
    target: Mutex<String>,
    revoke: Mutex<Option<(Owner, String)>>,
}

impl AccessPolicy for Policy {
    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        if origin == Origin::Device && method == "agent.send" {
            let target = self.target.lock().unwrap();
            ensure!(
                input["workspaceId"] == target.as_str(),
                "private policy denial"
            );
            ensure!(
                input["activeTurnBehavior"] == "queue",
                "active control denied"
            );
            ensure!(
                input.get("sourceAgentId").is_none(),
                "agent impersonation denied"
            );
            if let Some((owner, id)) = self.revoke.lock().unwrap().take() {
                ensure!(session == Some(id.as_str()), "unexpected device");
                ensure!(owner.revoke(&id)?, "device was already revoked");
            }
        }
        ensure!(
            origin != Origin::Device || !matches!(method, "agent.stop" | "agent.steer"),
            "active control denied"
        );
        Ok(())
    }
}

#[tokio::test]
async fn paired_queue_is_device_scoped_replayable_and_checked_again_at_commit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("host");
    let project = dir.path().join("project");
    fs::create_dir(&project)?;
    init_home(&home)?;
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}", relay.local_addr()?);
    let endpoint = RelayEndpoint::parse(&url)?;
    let (stop, stopping) = tokio::sync::oneshot::channel::<()>();
    let relay_task = tokio::spawn(async move {
        axum::serve(relay, pilsner_relay::relay())
            .with_graceful_shutdown(async {
                let _ = stopping.await;
            })
            .await
    });
    fs::write(
        home.join("config.json"),
        json!({"listen":"127.0.0.1:0","relayUrl":url,
        "providers":{"codex":{"command":"/bin/false","probe":false}}})
        .to_string(),
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let mut cli = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let ws = cli
        .request("workspace.create", json!({"cwd":project}))
        .await?;
    let ws = ws["id"].as_str().unwrap();
    *policy.target.lock().unwrap() = ws.into();
    let target = cli
        .request("agent.create", json!({"workspaceId":ws,"provider":"codex"}))
        .await?;
    let id = target["id"].as_str().unwrap();
    let owner = Owner::open(&home.join("identities/links"), &daemon.endpoint.server_id)?;
    let ttl = Duration::from_secs(60);
    let registry = Registry::open(&dir.path().join("registry"))?;
    let observe = registry
        .pair(&owner.invite(&endpoint, Scope::Observe, ttl)?, "Observe")
        .await?;
    let mut observer = registry.connect(&observe.id).await?;
    let op = |text: &str, key: &str| Operation::queue_prompt(id.into(), text.into(), key.into());
    assert!(
        observer
            .request(Operation::Status)
            .await?
            .get("pairedQueuePrompt")
            .is_none()
    );
    assert!(observer.request(op("Read only", "blocked")?).await.is_err());
    drop(observer);

    let first = registry
        .pair_with_label(
            &owner.invite(&endpoint, Scope::Interact, ttl)?,
            "Interactive",
            None,
        )
        .await?;
    let mut live = registry.connect(&first.id).await?;
    assert_eq!(
        live.request(Operation::Status).await?["pairedQueuePrompt"],
        true
    );
    let expected =
        json!({"accepted":true,"agentId":id,"messageId":"same_input","activeTurnBehavior":"queue"});
    assert_eq!(
        live.request(op("Fixture private body", "same_input")?)
            .await?,
        expected
    );
    drop(live);
    let mut retry = registry.connect(&first.id).await?;
    assert_eq!(
        retry
            .request(op("Fixture private body", "same_input")?)
            .await?,
        expected
    );
    let changed = retry
        .request(op("Different fixture body", "same_input")?)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        changed.contains("host_operation_failed") && !changed.contains("fixture body"),
        "{changed}"
    );
    drop(retry);

    // A separate registry allows a distinct device grant for the same host.
    let other_registry = Registry::open(&dir.path().join("other-registry"))?;
    let second = other_registry
        .pair(&owner.invite(&endpoint, Scope::Interact, ttl)?, "Second")
        .await?;
    let mut other = other_registry.connect(&second.id).await?;
    assert_eq!(
        other
            .request(op("Different fixture body", "same_input")?)
            .await?,
        expected
    );
    drop(other);

    *policy.revoke.lock().unwrap() = Some((owner.clone(), second.device_id.clone()));
    let mut other = other_registry.connect(&second.id).await?;
    assert!(
        other
            .request(op("Never persist", "revoked_before_commit")?)
            .await
            .is_err()
    );
    drop(other);
    assert!(other_registry.connect(&second.id).await.is_err());
    let db = Store::open(&home.join("data/pilsner.db"))?;
    for device in [&first.device_id, &second.device_id] {
        assert!(db.has_message_receipt(&format!("paired-queue-v1-{device}:same_input"))?);
    }
    assert!(!db.has_message_receipt(&format!(
        "paired-queue-v1-{}:revoked_before_commit",
        second.device_id
    ))?);
    assert!(!db.has_message_receipt(&format!("paired-queue-v1-{}:blocked", observe.device_id))?);
    drop(db);
    daemon.stop(&mut cli).await?;
    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(5), relay_task).await???;
    Ok(())
}
