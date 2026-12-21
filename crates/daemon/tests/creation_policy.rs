//! Creation recovery cannot substitute a request key for fresh resource grants.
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
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::timeout;

#[derive(Default)]
struct Policy {
    denied: Mutex<Option<(&'static str, String)>>,
}
impl AccessPolicy for Policy {
    fn authorize(&self, _: Origin, _: Option<&str>, method: &str, scope: &Value) -> Result<()> {
        if let Some((action, id)) = &*self.denied.lock().unwrap() {
            ensure!(
                method != *action || scope["id"].as_str() != Some(id.as_str()),
                "private denial reason"
            );
        }
        Ok(())
    }
}

async fn request(client: &mut Client, mut body: Value) -> Result<Value> {
    let id = uuid::Uuid::new_v4().to_string();
    body["requestId"] = json!(id);
    client.send_session(body).await?;
    timeout(Duration::from_secs(15), async {
        loop {
            let reply = client.recv().await?;
            if reply["message"]["payload"]["requestId"] == id {
                return Ok(reply["message"]["payload"].clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn creation_subscription_and_replay_need_current_workspace_and_agent_access() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let project = temp.path().join("project");
    fs::create_dir(&project)?;
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let body = json!({"type":"workspace.create.request","idempotencyKey":"registered",
        "source":{"kind":"directory","path":project},"subscribe":false,
        "agent":{"config":{"provider":"codex","title":"confidential conversation"}}});
    let result = request(&mut client, body.clone()).await?;
    assert!(result["error"].is_null());
    let query = json!({"type":"creation.subscribe.request","kind":"workspace",
        "idempotencyKey":"registered","subscribe":true});
    for (action, field) in [("workspace.get", "workspace"), ("agent.get", "agent")] {
        let id = result[field]["id"].as_str().unwrap().to_owned();
        *policy.denied.lock().unwrap() = Some((action, id));
        for request_body in [query.clone(), body.clone()] {
            let refused = request(&mut client, request_body).await?;
            assert!(refused["error"].is_string());
            assert!(refused["snapshot"].is_null() && refused["creation"].is_null());
            assert!(refused["subscriptionId"].is_null());
            assert!(!refused.to_string().contains("confidential"));
            assert!(!refused.to_string().contains("private denial reason"));
        }
        *policy.denied.lock().unwrap() = None;
        let restored = request(&mut client, query.clone()).await?;
        assert_eq!(restored["snapshot"], result["creation"]);
        assert!(restored["subscriptionId"].is_string());
    }
    daemon.stop(&mut client).await
}

#[tokio::test]
async fn background_creation_keeps_independent_workspace_and_agent_visibility() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let project = temp.path().join("project");
    fs::create_dir(&project)?;
    init_home(&home)?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({"listen":"127.0.0.1:0","providers":providers}))?,
    )?;
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, Arc::new(Policy::default())),
    )
    .await?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    assert_eq!(client.info["features"]["backgroundWorkspaces"], true);
    assert_eq!(client.info["features"]["backgroundAgents"], true);

    let workspace = |key: &str, background: bool| {
        json!({"type":"workspace.create.request","idempotencyKey":key,
            "source":{"kind":"directory","path":project},"subscribe":false,"background":background,
            "agent":{"config":{"provider":"codex"}}})
    };
    let hidden_request = workspace("hidden", true);
    let hidden = request(&mut client, hidden_request.clone()).await?;
    assert!(hidden["error"].is_null(), "{hidden}");
    assert_eq!(hidden["workspace"]["background"], true);
    assert_eq!(hidden["agent"]["background"], false);
    assert_eq!(hidden["workspace"]["id"], hidden["agent"]["workspaceId"]);
    assert_eq!(
        request(&mut client, hidden_request).await?["creation"],
        hidden["creation"]
    );
    let shown = request(&mut client, workspace("shown", false)).await?;
    assert!(shown["error"].is_null(), "{shown}");
    assert_eq!(shown["workspace"]["background"], false);
    assert_eq!(shown["agent"]["background"], false);
    let quiet = request(
        &mut client,
        json!({"type":"agent.create.request","idempotencyKey":"quiet","subscribe":false,
            "workspaceId":shown["workspace"]["id"],"background":true,
            "config":{"provider":"codex"}}),
    )
    .await?;
    assert!(quiet["error"].is_null(), "{quiet}");
    assert_eq!(quiet["agent"]["background"], true);
    assert_eq!(quiet["agent"]["workspaceId"], shown["workspace"]["id"]);

    let automatic = request(
        &mut client,
        json!({"type":"agent.create.request","idempotencyKey":"automatic","subscribe":false,
            "background":true,"config":{"provider":"codex","cwd":project}}),
    )
    .await?;
    assert!(automatic["error"].is_null(), "{automatic}");
    assert_eq!(automatic["agent"]["background"], true);
    assert_ne!(
        automatic["agent"]["workspaceId"],
        quiet["agent"]["workspaceId"]
    );

    let mut invalid = workspace("invalid", true);
    invalid["agent"]["background"] = json!(false);
    let mut malformed = workspace("malformed", true);
    malformed["background"] = json!("true");
    let mut caller = workspace("caller", true);
    caller["callerAgentId"] = hidden["agent"]["id"].clone();
    let mut nested_caller = workspace("nested-caller", false);
    nested_caller["agent"]["callerAgentId"] = quiet["agent"]["id"].clone();
    let caller_only = json!({"type":"agent.create.request","idempotencyKey":"caller-only",
        "callerAgentId":hidden["agent"]["id"],"config":{"provider":"codex","cwd":project}});
    let mut legacy_invalid = invalid.clone();
    legacy_invalid
        .as_object_mut()
        .unwrap()
        .remove("idempotencyKey");
    for bad in [
        invalid,
        malformed,
        caller,
        nested_caller,
        caller_only,
        legacy_invalid,
    ] {
        assert!(request(&mut client, bad).await?["error"].is_string());
    }

    for (kind, resource, expected) in [
        (
            "fetch_workspaces_request",
            "workspace",
            vec![
                &shown["workspace"]["id"],
                &hidden["workspace"]["id"],
                &automatic["agent"]["workspaceId"],
            ],
        ),
        (
            "fetch_agents_request",
            "agent",
            vec![
                &shown["agent"]["id"],
                &hidden["agent"]["id"],
                &quiet["agent"]["id"],
                &automatic["agent"]["id"],
            ],
        ),
    ] {
        for visible in [false, true] {
            let mut query = json!({"type":kind});
            if kind == "fetch_agents_request" {
                query["scope"] = json!("active");
            }
            if visible {
                query["filter"] = json!({"includeBackground":true});
            }
            let listed = request(&mut client, query).await?;
            let entries = listed["entries"].as_array().unwrap();
            let ids = entries
                .iter()
                .map(|item| {
                    if resource == "agent" {
                        &item["agent"]["id"]
                    } else {
                        &item["id"]
                    }
                })
                .collect::<Vec<_>>();
            let expected = if visible {
                expected.as_slice()
            } else {
                &expected[..1]
            };
            assert_eq!(ids.len(), expected.len(), "{listed}");
            assert!(expected.iter().all(|id| ids.contains(id)), "{listed}");
        }
    }
    let exact = request(
        &mut client,
        json!({"type":"fetch_workspace_request",
        "workspaceId":hidden["workspace"]["id"]}),
    )
    .await?;
    assert_eq!(exact["workspace"]["id"], hidden["workspace"]["id"]);
    daemon.stop(&mut client).await
}

#[tokio::test]
async fn malformed_tool_policy_leaves_creation_keys_and_workspaces_unreserved() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let project = temp.path().join("project");
    fs::create_dir(&project)?;
    init_home(&home)?;
    let providers = ["claude", "codex", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.to_owned(), json!({"disabled":true,"probe":false})))
        .collect::<serde_json::Map<_, _>>();
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({"listen":"127.0.0.1:0","providers":providers}))?,
    )?;
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, Arc::new(Policy::default())),
    )
    .await?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;

    let mut combined = json!({
        "type":"workspace.create.request","idempotencyKey":"combined","subscribe":false,
        "workspaceId":"wks_0123456789abcdef","source":{"kind":"directory","path":project},
        "agent":{"config":{"provider":"codex","toolPolicy":null}}
    });
    let mut legacy = combined.clone();
    legacy.as_object_mut().unwrap().remove("idempotencyKey");
    legacy.as_object_mut().unwrap().remove("subscribe");
    legacy["workspaceId"] = json!("wks_1123456789abcdef");
    let mut standalone = json!({
        "type":"agent.create.request","idempotencyKey":"standalone","subscribe":false,
        "config":{"provider":"codex","cwd":project,
            "toolPolicy":{"preapproved":[{"kind":"tool","name":"*"}]}}
    });
    for invalid in [combined.clone(), standalone.clone(), legacy] {
        let refused = request(&mut client, invalid).await?;
        assert!(refused["error"].is_string(), "{refused}");
        assert!(refused["creation"].is_null(), "{refused}");
        assert!(refused["workspace"].is_null(), "{refused}");
        assert!(refused["agent"].is_null(), "{refused}");
    }
    let listing = request(&mut client, json!({"type":"fetch_workspaces_request"})).await?;
    assert_eq!(listing["entries"], json!([]));

    let policy = json!({"preapproved":[],"unmatched":"deny"});
    combined["agent"]["config"]["toolPolicy"] = policy.clone();
    standalone["config"]["toolPolicy"] = policy;
    let created = request(&mut client, combined).await?;
    assert!(created["error"].is_null(), "{created}");
    standalone["workspaceId"] = created["workspace"]["id"].clone();
    let created = request(&mut client, standalone).await?;
    assert!(created["error"].is_null(), "{created}");

    let refused = request(
        &mut client,
        json!({"type":"schedule/create","prompt":"Scheduled task",
            "cadence":{"type":"every","everyMs":60000},
            "target":{"type":"new-agent","config":{"provider":"codex","cwd":project,"toolPolicy":null}}}),
    )
    .await?;
    assert_eq!(
        refused["error"],
        "toolPolicy is not supported for schedules"
    );
    assert!(refused["schedule"].is_null());
    let refused = client
        .request("schedule.tools.create", json!({"toolPolicy":null}))
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("unsupported schedule argument"),
        "{refused}"
    );
    daemon.stop(&mut client).await
}
