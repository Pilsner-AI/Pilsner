#![cfg(unix)]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::Result;
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{access::Community, init_home, serve_with_policy};
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};

async fn action(client: &mut Client, action: Value) -> Result<Value> {
    client
        .send_session(json!({
            "type":"workspace.editor.action.request","requestId":"editor-fixture",
            "workspaceId":"workspace-fixture","path":"fixture.elf","action":action
        }))
        .await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = client.recv().await?;
            if frame["message"]["payload"]["requestId"] == "editor-fixture" {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn editor_worker_rejects_password_callers_and_unrecognized_arguments() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?.join("host");
    init_home(&home)?;
    let password = "editor-fixture-password";
    let password_file = home.join("fixture-password");
    fs::write(&password_file, password)?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    fs::write(
        home.join("config.json"),
        json!({
            "passwordFile":password_file, "providers":providers,
        })
        .to_string(),
    )?;
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(
            home.clone(),
            Some("127.0.0.1:0".into()),
            None,
            Arc::new(Community),
        ),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut visitor = Client::connect(&url, Auth::Password(password.into())).await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token)).await?;
    assert!(visitor.info["features"]["pilsnerEditorNativeDebug"].is_null());
    assert!(visitor.info["features"]["pilsnerEditorNativeSourceStep"].is_null());
    assert!(visitor.info["features"]["pilsnerEditorNativeSourceBreakpoint"].is_null());
    assert!(visitor.info["features"]["pilsnerEditorHover"].is_null());
    let debug = json!({"kind":"debugNative","revision":format!("sha256:{}", "a".repeat(64))});
    let reply = action(&mut visitor, debug.clone()).await?;
    assert_eq!(reply["type"], "workspace.editor.action.response");
    assert_eq!(reply["payload"]["result"], json!({"status":"denied"}));
    let mut extra = debug.clone();
    extra["command"] = json!("/bin/true");
    let reply = action(&mut owner, extra).await?;
    assert_eq!(reply["type"], "error");
    let missing = action(&mut owner, json!({"kind":"debugNative"})).await?;
    assert_eq!(missing["type"], "error");
    let reply = action(&mut owner, debug).await?;
    let expected = if owner.info["features"]["pilsnerEditorNativeDebug"] == true {
        "invalidFile"
    } else {
        "unavailable"
    };
    assert_eq!(reply["payload"]["result"], json!({"status":expected}));
    let next = json!({"kind":"debugNativeLine","revision":format!("sha256:{}", "a".repeat(64))});
    assert_eq!(
        action(&mut visitor, next.clone()).await?["payload"]["result"],
        json!({"status":"denied"})
    );
    assert_eq!(
        action(&mut owner, next).await?["payload"]["result"],
        json!({"status":expected})
    );
    assert_eq!(
        action(
            &mut owner,
            json!({"kind":"debugNativeLine","revision":"sha256:bad"})
        )
        .await?["type"],
        "error"
    );
    let breakpoint = json!({
        "kind": "debugNativeBreakpoint", "revision": format!("sha256:{}", "a".repeat(64)),
        "source": {"path":"src/lib.rs", "line":15}
    });
    assert_eq!(
        action(&mut visitor, breakpoint.clone()).await?["payload"]["result"],
        json!({"status":"denied"})
    );
    assert_eq!(
        action(&mut owner, breakpoint.clone()).await?["payload"]["result"],
        json!({"status":expected})
    );
    for invalid in [
        json!({"path":"src/lib.rs", "line":0}),
        json!({"path":"src/../lib.rs", "line":15}),
        json!({"path":"src/lib.rs", "line":15, "address":10}),
    ] {
        let mut bad = breakpoint.clone();
        bad["source"] = invalid;
        assert_eq!(action(&mut owner, bad).await?["type"], "error");
    }
    daemon.stop(&mut owner).await
}
