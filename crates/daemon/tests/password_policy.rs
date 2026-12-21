//! Authorization is rechecked after hashing and receives no credential material.
#![cfg(unix)]
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const METHOD: &str = "daemon.auth.password.set.request";

struct Grant(AtomicUsize);
impl AccessPolicy for Grant {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        if method == METHOD {
            assert!(input.is_null(), "credential request reached policy");
            ensure!(
                self.0
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .is_ok(),
                "private policy detail"
            );
        }
        Ok(())
    }
}

#[tokio::test]
async fn denied_and_revoked_owner_grants_leave_the_saved_and_live_config_unchanged() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().canonicalize()?.join("host");
    init_home(&home)?;
    let config = home.join("config.json");
    let before = br#"{"listen":"127.0.0.1:0"}"#;
    fs::write(&config, before)?;
    let permission = Arc::new(Grant(AtomicUsize::new(0)));
    let host = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, permission.clone()),
    )
    .await?;
    let mut owner = Client::connect(
        &format!("ws://{}/ws", host.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    assert_ne!(owner.info["features"]["daemonPasswordManagement"], true);
    for (id, budget) in [("denied", 0), ("revoked", 1)] {
        permission.0.store(budget, Ordering::SeqCst);
        owner
            .send_session(json!({
                "type":METHOD, "requestId":id,
                "password":"private-proposed-input", "currentPassword":"private-current-input"
            }))
            .await?;
        let frame = tokio::time::timeout(Duration::from_secs(30), owner.recv()).await??;
        assert_eq!(frame["message"]["type"], "rpc_error");
        let error = &frame["message"]["payload"];
        assert_eq!(error["requestId"], id);
        assert_eq!(error["code"], "forbidden");
        assert!(!error.to_string().contains("private"));
        assert_eq!(permission.0.load(Ordering::SeqCst), 0);
        assert_eq!(fs::read(&config)?, before);
    }
    let reconnect = Client::connect(
        &format!("ws://{}/ws", host.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    assert_eq!(reconnect.info["passwordConfigured"], false);
    drop(reconnect);
    host.stop(&mut owner).await
}
