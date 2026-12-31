//! Permission tooling must authorize canonical resources before sending any provider reply.
#![cfg(unix)]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use self::daemon_fixture::DaemonFixture;
use anyhow::{Result, ensure};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    serve_with_policy,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};

#[derive(Default)]
struct PermissionPolicy {
    target: Mutex<Option<(String, String, String)>>,
    canonical_list_seen: AtomicBool,
}

impl AccessPolicy for PermissionPolicy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, input: &Value) -> Result<()> {
        let target = self.target.lock().unwrap();
        let Some((agent, workspace, request)) = target.as_ref() else {
            return Ok(());
        };
        if method == "permission.list" && input["workspaceId"].is_string() {
            ensure!(
                input["id"] == *agent
                    && input["agentId"] == *agent
                    && input["workspaceId"] == *workspace,
                "unresolved list target"
            );
            self.canonical_list_seen.store(true, Ordering::SeqCst);
            anyhow::bail!("permission listing restricted");
        }
        if method == "permission.resolve" {
            ensure!(
                input["id"] == *agent
                    && input["agentId"] == *agent
                    && input["workspaceId"] == *workspace
                    && input["requestId"] == *request
                    && matches!(input["choice"].as_str(), Some("allow_once" | "cancel")),
                "unresolved permission decision"
            );
            if input["choice"] == "cancel" {
                return Ok(());
            }
            anyhow::bail!("permission decision restricted");
        }
        if method == "agent.stop" {
            ensure!(
                input["id"] == *agent
                    && input["agentId"] == *agent
                    && input["workspaceId"] == *workspace,
                "unresolved stop target"
            );
            anyhow::bail!("turn interruption restricted");
        }
        Ok(())
    }
}

#[tokio::test]
async fn mcp_permission_uses_resolved_policy_and_refuses_password_sessions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    pilsner_daemon::init_home(&home)?;
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../providers/tests/permissions_fixture.py");
    let password = "synthetic-permissions-password";
    let password_file = dir.path().join("password");
    fs::write(&password_file, password)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","passwordFile":password_file,"providers":{
                "codex":{"command":"python3","args":[fixture,"codex"],"probe":false,"models":[{"id":"fixture"}],
                "env":{"PILSNER_PERMISSION_FIXTURE":"file"}}
            }
        }))?,
    )?;
    let policy = Arc::new(PermissionPolicy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let endpoint = &daemon.endpoint;
    let url = format!("ws://{}/ws", endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token)).await?;
    let mut visitor = Client::connect(&url, Auth::Password(password.into())).await?;
    let caller = owner
        .request("agent.create", json!({"cwd":dir.path(),"provider":"codex"}))
        .await?;
    let child = owner
        .request(
            "mcp.agent.create",
            json!({"workspace":caller["workspaceId"],"agent":caller["id"],
                "args":{"provider":"codex/fixture","initialPrompt":"fixture decision",
                        "title":"Fixture child","notifyOnFinish":false}}),
        )
        .await?;
    let child = owner
        .request("agent.get", json!({"id":child["agentId"]}))
        .await?;
    let list = json!({"agent":caller["id"],"args":{}});
    let visible = timeout(Duration::from_secs(15), async {
        loop {
            let list = owner.request("mcp.permission.list", list.clone()).await?;
            if list["permissions"][0]["request"]["id"].is_string() {
                break Ok::<Value, anyhow::Error>(list);
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    let request = visible["permissions"][0]["request"]["id"].as_str().unwrap();
    let id = child["id"].as_str().unwrap();
    // No enterprise rules are active yet. A password connection must still
    // lack provider approval authority even for an exact, live request.
    let status = visitor
        .request("agent.status", json!({"agentId":id}))
        .await?;
    assert_eq!(status["snapshot"]["id"], id);
    assert_eq!(status["snapshot"]["pendingPermissions"], json!([]));
    for (method, args) in [
        ("permission.list", json!({"id":id})),
        (
            "permission.resolve",
            json!({"id":id,"requestId":request,"choice":"allow_once"}),
        ),
    ] {
        let refusal = visitor.request(method, args).await.unwrap_err();
        assert!(
            refusal
                .to_string()
                .contains("unavailable on this connection"),
            "{refusal:#}"
        );
    }
    visitor
        .send_session(json!({"type":"fetch_agents_request","requestId":"directory","scope":"active","sync":{}}))
        .await?;
    visitor
        .send_session(json!({"type":"fetch_agent_request","requestId":"read","agentId":id}))
        .await?;
    visitor
        .send_session(
            json!({"type":"agent_permission_response","requestId":request,
        "agentId":id,"response":{"behavior":"allow","selectedActionId":"allow_once"}}),
        )
        .await?;
    timeout(Duration::from_secs(5), async {
        let mut read = false;
        let mut directory = false;
        loop {
            let frame = visitor.recv().await?;
            let message = &frame["message"];
            let payload = &message["payload"];
            assert_ne!(message["type"], "agent_permission_request");
            if message["type"] == "fetch_agents_response" {
                let agent = payload["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["agent"]["id"] == id)
                    .expect("missing directory entry");
                assert_eq!(agent["agent"]["pendingPermissions"], json!([]));
                directory = true;
            }
            if message["type"] == "fetch_agent_response" {
                assert_eq!(payload["agent"]["id"], id);
                assert_eq!(payload["agent"]["pendingPermissions"], json!([]));
                read = true;
            }
            if payload["requestId"] == request {
                assert_eq!(message["type"], "error");
                assert!(
                    payload["message"]
                        .as_str()
                        .unwrap()
                        .contains("unavailable on this connection")
                );
                assert!(read && directory);
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await??;
    assert_eq!(
        owner.request("permission.list", json!({"id":id})).await?[0]["id"],
        request
    );
    *policy.target.lock().unwrap() = Some((
        id.to_owned(),
        child["workspaceId"].as_str().unwrap().to_owned(),
        request.to_owned(),
    ));
    let respond = json!({"agent":caller["id"],"args":{
        "agentId":id[..16].to_ascii_uppercase(),"requestId":request,"response":{"behavior":"allow"}
    }});
    assert_eq!(
        owner.request("mcp.permission.list", list.clone()).await?,
        json!({"permissions":[]})
    );
    assert!(policy.canonical_list_seen.load(Ordering::SeqCst));
    let refused = owner
        .request("mcp.permission.respond", respond.clone())
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("permission decision restricted"),
        "{refused:#}"
    );
    let mut interrupt = respond.clone();
    interrupt["args"]["response"] = json!({"behavior":"deny","interrupt":true});
    let refused = owner
        .request("mcp.permission.respond", interrupt)
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("turn interruption restricted"),
        "{refused:#}"
    );
    for (method, input) in [
        ("mcp.permission.list", list),
        ("mcp.permission.respond", respond),
    ] {
        let refused = visitor.request(method, input).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("local permission tool session required"),
            "{refused:#}"
        );
    }
    let pending = owner.request("permission.list", json!({"id":id})).await?;
    assert_eq!(pending[0]["id"], request);
    *policy.target.lock().unwrap() = None;
    assert_eq!(
        owner
            .request(
                "mcp.permission.respond",
                json!({"agent":caller["id"],"args":{
                    "agentId":id,"requestId":request,"response":{"behavior":"deny"}
                }})
            )
            .await?,
        json!({"success":true})
    );
    daemon.stop(&mut owner).await
}
