//! Pinned status must preserve the legacy status policy and omit private state.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, bail};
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
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::timeout;

#[test]
fn default_configuration_is_independent_of_other_hosts_and_test_launchers() -> Result<()> {
    // Isolate process-wide environment changes from concurrent daemon tests.
    const CHILD: &str = "PILSNER_DEFAULT_CONFIG_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let config = pilsner_daemon::Config::default();
        assert_eq!(config.listen, pilsner_daemon::DEFAULT_LISTEN);
        assert!(config.providers.is_empty());
        return Ok(());
    }
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "default_configuration_is_independent_of_other_hosts_and_test_launchers",
        ])
        .env(CHILD, "1")
        .env("PASEO_LISTEN", "127.0.0.1:1")
        .env("PILSNER_E2E_BINARY", "fixture")
        .status()?;
    assert!(status.success());
    Ok(())
}

#[derive(Default)]
struct Policy {
    refresh: AtomicBool,
    deny_catalog: AtomicBool,
}

impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, _: Option<&str>, action: &str, _: &Value) -> Result<()> {
        if (action == "provider.refresh" && !self.refresh.load(Ordering::SeqCst))
            || (matches!(
                action,
                "get_providers_snapshot_request" | "refresh_providers_snapshot_request"
            ) && self.deny_catalog.load(Ordering::SeqCst))
            || (action == "status" && origin != Origin::Local)
        {
            bail!("Synthetic private policy detail");
        }
        Ok(())
    }
}

async fn status(client: &mut Client, id: &str, args: Value) -> Result<Value> {
    request(client, "daemon.get_status.request", id, args).await
}

async fn request(client: &mut Client, method: &str, id: &str, mut request: Value) -> Result<Value> {
    request["type"] = json!(method);
    request["requestId"] = json!(id);
    client.send_session(request).await?;
    timeout(Duration::from_secs(5), async {
        loop {
            let frame = client.recv().await?;
            if frame["type"] == "session" && frame["message"]["payload"]["requestId"] == id {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn pinned_status_reports_live_identity_and_reuses_status_authority() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("host");
    init_home(&home)?;
    let password = "synthetic-status-password";
    let file = dir.path().join("synthetic-password-file");
    fs::write(&file, password)?;
    let private = "synthetic-private-provider-value";
    let marker = home.join("synthetic-probe-ran");
    let probe = dir.path().join("probe-fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(
            &probe,
            "#!/bin/sh\n: > synthetic-probe-ran\necho synthetic-private-provider-value\nexit 23\n",
        )?;
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o700))?;
    }
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:1","passwordFile":file,
            "providers":{"hiddenfixture":{
                "adapter":"codex","command":dir.path().join(private),
                "env":{"PRIVATE":private},"args":[private],"probeArgs":[private],"probe":true,
            }, "probefixture":{
                "adapter":"codex","command":probe,"probe":true,
            }}
        }))?,
    )?;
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
    let endpoint = &daemon.endpoint;
    let url = format!("ws://{}/ws", endpoint.listen);
    let mut visitor = Client::connect(&url, Auth::Password(password.into())).await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token.clone())).await?;
    assert_ne!(visitor.info["features"]["daemonStatusRpc"], true);
    assert_eq!(owner.info["features"]["daemonStatusRpc"], true);
    assert_ne!(owner.info["features"]["pilsnerRestartKeepTerminals"], true);
    assert!(visitor.request("status", json!({})).await.is_err());
    let denied = status(&mut visitor, "visitor", json!({})).await?;
    assert_eq!(denied["type"], "rpc_error");
    assert_eq!(denied["payload"]["code"], "access_denied");
    assert!(
        !denied
            .to_string()
            .contains("Synthetic private policy detail")
    );

    let allowed = owner.request("status", json!({})).await?;
    policy.deny_catalog.store(true, Ordering::SeqCst);
    for method in [
        "get_providers_snapshot_request",
        "refresh_providers_snapshot_request",
    ] {
        let denied = request(&mut owner, method, method, json!({})).await?;
        assert_eq!(denied["type"], "rpc_error");
        assert_eq!(denied["payload"]["requestType"], method);
        assert_eq!(denied["payload"]["code"], "forbidden");
        assert!(
            !denied
                .to_string()
                .contains("Synthetic private policy detail")
        );
    }
    let blocked = status(&mut owner, "no-catalog", json!({})).await?;
    assert_eq!(blocked["type"], "rpc_error");
    assert_eq!(blocked["payload"]["code"], "access_denied");
    let basic = status(
        &mut owner,
        "still-connected",
        json!({"includeProviders":false}),
    )
    .await?;
    assert_eq!(basic["type"], "daemon.get_status.response");
    assert_eq!(basic["payload"]["providers"], json!([]));
    policy.deny_catalog.store(false, Ordering::SeqCst);
    let frame = status(&mut owner, "owner", json!({})).await?;
    assert_eq!(frame["type"], "daemon.get_status.response");
    let data = &frame["payload"];
    for field in ["serverId", "pid", "version"] {
        assert_eq!(data[field], allowed[field]);
    }
    assert_eq!(data["listen"], endpoint.listen);
    assert_eq!(data["nodePath"], "");
    assert_eq!(data["passwordConfigured"], true);
    assert_eq!(data["passwordManagedByEnv"], false);
    let timestamp = data["startedAt"].as_str().unwrap_or_default();
    assert!(chrono::DateTime::parse_from_rfc3339(timestamp).is_ok());
    assert!(data["providers"].as_array().into_iter().flatten().any(|entry| {
        entry == &json!({"provider":"hiddenfixture","available":false,"error":"Provider executable not found."})
    }));
    for forbidden in [password, &token, private, "synthetic-password-file"] {
        assert!(!data.to_string().contains(forbidden));
    }
    if cfg!(unix) {
        let tailnet = &data["tailscale"];
        assert!(matches!(
            tailnet["state"].as_str(),
            Some("off" | "unavailable")
        ));
        assert_eq!(tailnet["disconnectsCurrentConnection"], false);
        assert!(tailnet["address"].is_null());
        assert_eq!(data["extraListeners"], json!([]));
    } else {
        assert!(data.get("tailscale").is_none());
        assert!(data.get("extraListeners").is_none());
    }
    for field in ["relay", "terminalCleanupUnconfirmed"] {
        assert!(data.get(field).is_none());
    }
    let filtered = status(
        &mut owner,
        "without-providers",
        json!({"includeProviders":false,"forceRefresh":true}),
    )
    .await?;
    assert_eq!(filtered["payload"]["providers"], json!([]));
    assert_eq!(filtered["payload"]["startedAt"], timestamp);
    let refresh = status(&mut owner, "refresh-denied", json!({"forceRefresh":true})).await?;
    assert_eq!(refresh["payload"]["code"], "access_denied");
    assert!(!marker.exists(), "read-only status ran a provider");
    #[cfg(unix)]
    {
        policy.refresh.store(true, Ordering::SeqCst);
        let refreshed =
            status(&mut owner, "authorized-probe", json!({"forceRefresh":true})).await?;
        assert_eq!(refreshed["type"], "daemon.get_status.response");
        assert!(
            marker.is_file(),
            "authorized refresh did not run the opted-in probe"
        );
        assert!(refreshed["payload"]["providers"].as_array().into_iter().flatten().any(|entry| {
            entry == &json!({"provider":"probefixture","available":false,"error":"Provider availability check failed."})
        }));
        assert!(!refreshed.to_string().contains(private));
    }
    let malformed = status(&mut owner, "invalid", json!({"includeProviders":"false"})).await?;
    assert_eq!(malformed["payload"]["code"], "invalid_request");
    visitor.close().await?;
    daemon.stop(&mut owner).await
}
