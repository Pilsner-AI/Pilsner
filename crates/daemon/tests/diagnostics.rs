//! A password login must not confer the host owner's diagnostic access.
use anyhow::Result;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{init_home, read_endpoint, serve};
use serde_json::json;
use std::{fs, time::Duration};
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn diagnostics_require_local_ownership_on_both_protocols() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("host");
    init_home(&home)?;
    let password = "synthetic-test-password";
    let file = dir.path().join("password");
    fs::write(&file, password)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({"listen":"127.0.0.1:0","passwordFile":file}))?,
    )?;
    let server = tokio::spawn(serve(home.clone(), None, None));
    let endpoint = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(ep) = read_endpoint(&home) {
                break ep;
            }
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await?;
    let url = format!("ws://{}/ws", endpoint.listen);
    let mut visitor = Client::connect(&url, Auth::Password(password.into())).await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token)).await?;
    let denied = visitor
        .request("daemon.diagnostics", json!({}))
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("local owner required"));
    visitor
        .send_session(json!({"type":"diagnostics.request","requestId":"probe"}))
        .await?;
    let error = timeout(Duration::from_secs(5), visitor.recv()).await??;
    assert_eq!(error["message"]["type"], "error");
    assert_eq!(error["message"]["payload"]["requestId"], "probe");
    assert!(!error.to_string().contains("residentBytes"));
    let stats = owner.request("daemon.diagnostics", json!({})).await?;
    assert_eq!(stats["runtime"]["connections"], 2);
    assert_eq!(stats["process"]["pid"], endpoint.pid);
    assert!(!stats.to_string().contains(password));
    visitor.close().await?;
    owner.request("daemon.stop", json!({})).await?;
    timeout(Duration::from_secs(5), server).await???;
    Ok(())
}
