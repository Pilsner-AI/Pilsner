//! Tool policy must authorize creation and each later provider decision.
#![cfg(unix)]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, bail};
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
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};

const COMMAND: &str = "synthetic-command-never-executed";
const PRIVATE_NOTE: &str = "synthetic-private-policy-denial";

#[derive(Default)]
struct Policy {
    deny: AtomicU8,
    denied: Mutex<Vec<(Origin, String, Value)>>,
}

impl AccessPolicy for Policy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        scope: &Value,
    ) -> Result<()> {
        let target = match self.deny.load(Ordering::SeqCst) {
            1 => "permission.resolve",
            2 => "agent_permission_response",
            _ => return Ok(()),
        };
        if method == target {
            self.denied
                .lock()
                .unwrap()
                .push((origin, method.to_owned(), scope.clone()));
            bail!(PRIVATE_NOTE);
        }
        Ok(())
    }
}

async fn exchange(client: &mut Client, mut body: Value) -> Result<Value> {
    let request = uuid::Uuid::new_v4().to_string();
    body["requestId"] = json!(request);
    client.send_session(body).await?;
    timeout(Duration::from_secs(15), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            if frame["type"] == "session" && message["payload"]["requestId"] == request {
                return Ok(message["payload"].clone());
            }
        }
    })
    .await
    .context("missing correlated fixture reply")?
}

#[tokio::test]
async fn tool_policy_needs_owner_creation_and_current_decision_authority() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("host");
    let project = temp.path().join("project");
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/support/tool_policy_provider.py");
    let started = temp.path().join("provider-started");
    let log = temp.path().join("decisions");
    fs::write(&log, "")?;
    fs::create_dir(&project)?;
    init_home(&home)?;
    let password_file = temp.path().join("password");
    let password = uuid::Uuid::new_v4().to_string();
    fs::write(&password_file, &password)?;
    let mut providers = json!({
        "codex":{"command":"python3","probe":false,"args":["-B",fixture,started,log],
        "models":[{"id":"fixture","isDefault":true}],"defaultModel":"fixture"},
    });
    for name in ["claude", "copilot", "omp", "opencode", "pi"] {
        providers[name] = json!({"disabled":true,"probe":false});
    }
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","passwordFile":password_file,"providers":providers,
        }))?,
    )?;
    let policy = Arc::new(Policy::default());
    let fixture = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let url = format!("ws://{}/ws", fixture.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token.clone())).await?;
    let mut visitor = Client::connect(&url, Auth::Password(password)).await?;
    assert_ne!(visitor.info["features"]["toolPolicyEvaluation"], true);

    let guard = json!({"preapproved":[{"kind":"tool","name":"CodexBash"}],"unmatched":"deny"});
    let creation = |key| {
        json!({"type":"workspace.create.request","idempotencyKey":key,"subscribe":false,
            "source":{"kind":"directory","path":project},
            "agent":{"config":{"provider":"codex","cwd":project,"toolPolicy":guard},"initialPrompt":"first"}})
    };
    let refused = exchange(&mut visitor, creation("visitor")).await?;
    assert!(refused["error"].is_string(), "expected creation refusal");
    assert!(refused["workspace"].is_null() && refused["agent"].is_null());
    let raw = json!({"cwd":project,"provider":"codex","model":"fixture","toolPolicy":guard,"prompt":"first"});
    assert!(visitor.request("agent.create", raw.clone()).await.is_err());
    assert_eq!(owner.request("workspace.list", json!({})).await?, json!([]));
    assert_eq!(owner.request("agent.list", json!({})).await?, json!([]));
    assert!(!started.exists());

    assert_eq!(owner.info["features"]["toolPolicyEvaluation"], true);
    let allowed = exchange(&mut owner, creation("owner")).await?;
    assert!(allowed["error"].is_null(), "owner creation did not succeed");
    let agent = allowed["agent"]["id"].as_str().context("missing agent")?;
    let workspace = allowed["workspace"]["id"]
        .as_str()
        .context("missing workspace")?;
    async fn decisions(log: &std::path::Path, count: usize) -> Result<Vec<String>> {
        timeout(Duration::from_secs(12), async {
            loop {
                let data = fs::read_to_string(log)?;
                let rows: Vec<_> = data.lines().map(str::to_owned).collect();
                if rows.len() >= count {
                    return Ok(rows);
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .context("provider did not receive a decision")?
    }
    assert_eq!(decisions(&log, 1).await?, ["accept"]);

    for (number, method) in [(1, "permission.resolve"), (2, "agent_permission_response")] {
        policy.deny.store(number, Ordering::SeqCst);
        let fresh_owner = Client::connect(&url, Auth::Local(token.clone())).await?;
        assert_ne!(fresh_owner.info["features"]["toolPolicyEvaluation"], true);
        fresh_owner.close().await?;
        let accepted = owner
            .request("agent.send", json!({"id":agent,"prompt":"next"}))
            .await?;
        assert!(
            accepted["ok"] == true
                || accepted["accepted"] == true
                || accepted["messageId"].is_string()
        );
        let expected = if number == 1 {
            vec!["accept", "decline"]
        } else {
            vec!["accept", "decline", "decline"]
        };
        assert_eq!(decisions(&log, number as usize + 1).await?, expected);
        assert_eq!(
            owner
                .request("permission.list", json!({"id":agent}))
                .await?,
            json!([])
        );
        let binding = policy
            .denied
            .lock()
            .unwrap()
            .iter()
            .find(|(_, action, input)| action == method && input["agentId"] == agent)
            .cloned()
            .context("no current scoped authority check")?;
        assert_eq!(binding.0, Origin::Local);
        assert_eq!(binding.2["workspaceId"], workspace);
        assert!(!binding.2.to_string().contains(COMMAND));
    }
    policy.deny.store(0, Ordering::SeqCst);
    visitor
        .request("agent.send", json!({"id":agent,"prompt":"visitor"}))
        .await?;
    assert_eq!(
        decisions(&log, 4).await?,
        ["accept", "decline", "decline", "decline"]
    );
    owner
        .request("agent.send", json!({"id":agent,"prompt":"owner again"}))
        .await?;
    assert_eq!(
        decisions(&log, 5).await?,
        ["accept", "decline", "decline", "decline", "accept"]
    );
    fixture.stop(&mut owner).await
}
