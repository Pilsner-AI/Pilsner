//! Host-directory policy applies to each read on an authenticated connection.
use anyhow::{Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    read_endpoint, serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};

struct DirectoryPolicy(AtomicBool);

impl AccessPolicy for DirectoryPolicy {
    fn authorize(&self, origin: Origin, _: Option<&str>, method: &str, _: &Value) -> Result<()> {
        ensure!(origin == Origin::Local, "expected local fixture owner");
        if method == "host.directory" {
            ensure!(
                self.0.load(Ordering::SeqCst),
                "host directory denied by fixture policy"
            );
        }
        Ok(())
    }
}

#[tokio::test]
async fn authenticated_connection_cannot_read_directory_after_policy_revocation() -> Result<()> {
    let fixture = tempfile::tempdir()?;
    let home = fixture.path().join("host");
    let policy = Arc::new(DirectoryPolicy(AtomicBool::new(true)));
    let server = tokio::spawn(serve_with_policy(
        home.clone(),
        Some("127.0.0.1:0".into()),
        None,
        policy.clone(),
    ));
    let endpoint = timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(endpoint) = read_endpoint(&home) {
                break endpoint;
            }
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await?;
    let credential = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", endpoint.listen),
        Auth::Local(credential),
    )
    .await?;
    let found = client.request("host.directory", json!({})).await?;
    assert_eq!(found["self"]["serverId"], endpoint.server_id);
    assert_eq!(found["hosts"], json!([]));

    policy.0.store(false, Ordering::SeqCst);
    let error = client
        .request("host.directory", json!({}))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("host directory denied by fixture policy")
    );

    // The denial is scoped to the operation, not to the connection.
    assert_eq!(
        client.request("status", json!({})).await?["serverId"],
        endpoint.server_id
    );
    client.request("daemon.stop", json!({})).await?;
    timeout(Duration::from_secs(5), server).await???;
    Ok(())
}
