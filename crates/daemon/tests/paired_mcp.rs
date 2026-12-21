#![cfg(unix)]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_host_links::{Registry, Scope};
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
use tokio::time::timeout;

const ACTION: &str = "mcp.host.read";
const ROUTE: &str = "hosts.route.open.request";
const PASSWORD: &str = "paired-mcp-fixture-password";
const POLICY_ERROR: &str = "paired-mcp-fixture-private-policy-error";
const TITLE: &str = "Paired MCP fixture";
const PRIVATE_DATA: &str = "paired-mcp-fixture-private-metadata";
const DEADLINE: Duration = Duration::from_secs(20);

struct ManagerPolicy {
    server: String,
    revoked: Arc<AtomicBool>,
    checks: Mutex<Vec<(Origin, Value, bool)>>,
}

impl AccessPolicy for ManagerPolicy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        if method == ROUTE {
            let revoked = self.revoked.load(Ordering::SeqCst);
            self.checks
                .lock()
                .unwrap()
                .push((origin, input.clone(), revoked));
            ensure!(origin == Origin::Local, "{POLICY_ERROR}");
            ensure!(input == &json!({"serverId":self.server}), "{POLICY_ERROR}");
            ensure!(!revoked, "{POLICY_ERROR}");
        }
        Ok(())
    }
}

#[derive(Default)]
struct DestinationRules {
    device: String,
    agent: String,
    workspace: String,
    deny_workspace: bool,
    deny_history: bool,
    denied_history: bool,
    revoke_manager_on_agent: bool,
    seen_agent: bool,
    denied_workspace: bool,
}

struct DestinationPolicy {
    rules: Mutex<DestinationRules>,
    manager_revoked: Arc<AtomicBool>,
}

impl AccessPolicy for DestinationPolicy {
    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        if !matches!(method, "agent.get" | "workspace.get" | "agent.logs") {
            return Ok(());
        }
        let mut rules = self.rules.lock().unwrap();
        if method == "agent.logs"
            && rules.deny_history
            && input["id"] == rules.agent
            && input["workspaceId"] == rules.workspace
        {
            ensure!(
                origin == Origin::Device && session == Some(rules.device.as_str()),
                "{POLICY_ERROR}"
            );
            rules.denied_history = true;
            anyhow::bail!("{POLICY_ERROR}");
        }
        // Match the resource check after lookup, where both IDs are known.
        if method == "agent.get"
            && input["agentId"] == rules.agent
            && input["workspaceId"] == rules.workspace
        {
            ensure!(
                origin == Origin::Device && session == Some(rules.device.as_str()),
                "{POLICY_ERROR}"
            );
            rules.seen_agent = true;
            if rules.revoke_manager_on_agent {
                self.manager_revoked.store(true, Ordering::SeqCst);
            }
        }
        if method == "workspace.get"
            && input["workspaceId"] == rules.workspace
            && rules.deny_workspace
        {
            ensure!(
                origin == Origin::Device && session == Some(rules.device.as_str()),
                "{POLICY_ERROR}"
            );
            rules.denied_workspace = true;
            anyhow::bail!("{POLICY_ERROR}");
        }
        Ok(())
    }
}

fn configure(home: &Path, options: Value) -> Result<()> {
    init_home(home)?;
    let mut config = json!({
        "listen":"127.0.0.1:0",
        "providers":{
            "codex":{"command":"/bin/false","probe":false},
            "claude":{"disabled":true,"probe":false},
            "copilot":{"disabled":true,"probe":false},
            "omp":{"disabled":true,"probe":false},
            "opencode":{"disabled":true,"probe":false},
            "pi":{"disabled":true,"probe":false}
        }
    });
    config
        .as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    fs::write(home.join("config.json"), serde_json::to_vec(&config)?)?;
    Ok(())
}

async fn correlated(client: &mut Client, mut request: Value) -> Result<Value> {
    let id = uuid::Uuid::new_v4().to_string();
    request["requestId"] = json!(id);
    client.send_session(request).await?;
    timeout(DEADLINE, async {
        loop {
            let frame = client.recv().await?;
            if frame["message"]["payload"]["requestId"] == id {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await
    .context("fixture request timed out")?
}

async fn read(client: &mut Client, args: Value, credentials: &[&str]) -> Result<Value> {
    let reply = correlated(
        client,
        json!({"type":"pilsner.request","action":ACTION,"args":args,
            "idempotencyKey":uuid::Uuid::new_v4().to_string()}),
    )
    .await?;
    let encoded = reply.to_string();
    for private in [POLICY_ERROR, PRIVATE_DATA, PASSWORD, "pilsner-invite-v1."]
        .iter()
        .chain(credentials)
    {
        ensure!(
            !encoded.contains(private),
            "paired read exposed a private value"
        );
    }
    Ok(reply)
}

fn result(reply: &Value, server: &str, method: &str) -> Result<Value> {
    ensure!(
        reply["type"] == "pilsner.response",
        "{method} did not succeed"
    );
    let result = &reply["payload"]["result"];
    ensure!(
        result["serverId"] == server,
        "{method} returned the wrong host"
    );
    Ok(result.clone())
}

fn refused(reply: &Value, case: &str) -> Result<()> {
    ensure!(
        reply["type"] == "error",
        "{case} did not return a correlated refusal"
    );
    ensure!(
        reply["payload"].get("result").is_none() && !reply.to_string().contains(TITLE),
        "{case} returned host data"
    );
    Ok(())
}

#[tokio::test]
async fn paired_mcp_reads_enforce_manager_and_destination_policy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manager_home = dir.path().join("manager");
    let destination_home = dir.path().join("destination");
    let password_file = dir.path().join("password");
    fs::write(&password_file, PASSWORD)?;

    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let relay_url = format!("ws://{}", relay.local_addr()?);
    let (stop_relay, relay_stop) = tokio::sync::oneshot::channel::<()>();
    let relay_task = tokio::spawn(async move {
        axum::serve(relay, pilsner_relay::relay())
            .with_graceful_shutdown(async {
                let _ = relay_stop.await;
            })
            .await
    });

    configure(&destination_home, json!({"relayUrl":relay_url}))?;
    configure(&manager_home, json!({"passwordFile":password_file}))?;
    let revoked = Arc::new(AtomicBool::new(false));
    let destination_policy = Arc::new(DestinationPolicy {
        rules: Mutex::default(),
        manager_revoked: revoked.clone(),
    });
    let destination = DaemonFixture::start(
        &destination_home,
        serve_with_policy(
            destination_home.clone(),
            None,
            None,
            destination_policy.clone(),
        ),
    )
    .await?;
    let server = &destination.endpoint.server_id;
    let manager_policy = Arc::new(ManagerPolicy {
        server: server.clone(),
        revoked: revoked.clone(),
        checks: Mutex::default(),
    });
    let manager = DaemonFixture::start(
        &manager_home,
        serve_with_policy(manager_home.clone(), None, None, manager_policy.clone()),
    )
    .await?;

    let destination_token = fs::read_to_string(destination_home.join("runtime/local-credential"))?;
    let manager_token = fs::read_to_string(manager_home.join("runtime/local-credential"))?;
    let mut destination_owner = Client::connect(
        &format!("ws://{}/ws", destination.endpoint.listen),
        Auth::Local(destination_token.clone()),
    )
    .await?;
    let manager_url = format!("ws://{}/ws", manager.endpoint.listen);
    let mut owner = Client::connect(&manager_url, Auth::Local(manager_token.clone())).await?;
    let mut visitor = Client::connect(&manager_url, Auth::Password(PASSWORD.into())).await?;

    let cwd = dir.path().join("destination-workspace");
    fs::create_dir(&cwd)?;
    let workspace = destination_owner
        .request("workspace.create", json!({"cwd":cwd}))
        .await?;
    let workspace_id = workspace["id"]
        .as_str()
        .context("missing fixture workspace ID")?;
    let agent = destination_owner
        .request(
            "agent.create",
            json!({
                "workspaceId":workspace_id,"provider":"codex","title":TITLE,
                "metadata":{"private":PRIVATE_DATA}
            }),
        )
        .await?;
    let agent_id = agent["id"].as_str().context("missing fixture agent ID")?;

    let pair = correlated(
        &mut destination_owner,
        json!({"type":"daemon.get_pairing_offer.request"}),
    )
    .await?;
    let invitation = pair["payload"]["url"]
        .as_str()
        .context("missing fixture pairing offer")?;
    let registry = Registry::open(&manager_home.join("identities/links"))?;
    let registration = timeout(DEADLINE, registry.pair(invitation, "MCP fixture"))
        .await?
        .map_err(|_| anyhow::anyhow!("fixture pairing failed"))?;
    ensure!(
        registration.id == *server && registration.scope == Scope::Observe,
        "unexpected pairing"
    );
    {
        let mut rules = destination_policy.rules.lock().unwrap();
        rules.device.clone_from(&registration.device_id);
        rules.agent = agent_id.into();
        rules.workspace = workspace_id.into();
    }
    let credentials = [
        destination_token.trim(),
        manager_token.trim(),
        invitation,
        registration.device_id.as_str(),
    ];
    let route = |method: &str, args: Value| json!({"serverId":server,"method":method,"args":args});
    let agent_args = json!({"agentId":agent_id});
    let workspace_args = json!({"workspaceId":workspace_id});
    let status = route("agent.status", agent_args.clone());
    let inspect = route("workspace.inspect", workspace_args.clone());

    for (method, args, pointer, expected) in [
        ("agent.status", agent_args, "/snapshot/id", agent_id),
        ("agent.discover", json!({}), "/agents/0/agentId", agent_id),
        (
            "workspace.discover",
            json!({}),
            "/workspaces/0/workspaceId",
            workspace_id,
        ),
        (
            "workspace.inspect",
            workspace_args,
            "/workspaceId",
            workspace_id,
        ),
    ] {
        let reply = read(&mut owner, route(method, args), &credentials).await?;
        let data = result(&reply, server, method)?;
        ensure!(
            data.pointer(pointer).and_then(Value::as_str) == Some(expected),
            "{method} did not return the destination record"
        );
    }
    ensure!(
        destination_policy.rules.lock().unwrap().seen_agent,
        "destination did not check agent.get for the device"
    );
    manager_policy.checks.lock().unwrap().clear();

    refused(
        &read(&mut visitor, status.clone(), &credentials).await?,
        "password read",
    )?;
    let nested = json!({"agentId":agent_id,"serverId":server});
    for (args, case) in [
        (
            route("agent.get", json!({"agentId":agent_id})),
            "wrong method",
        ),
        (route("agent.status", nested.clone()), "nested selector"),
        (
            json!({"method":"agent.status","args":nested}),
            "missing top-level selector",
        ),
    ] {
        refused(&read(&mut owner, args, &credentials).await?, case)?;
    }
    ensure!(
        manager_policy.checks.lock().unwrap().is_empty(),
        "an invalid caller or request reached route authorization"
    );

    destination_policy.rules.lock().unwrap().deny_workspace = true;
    refused(
        &read(&mut owner, inspect.clone(), &credentials).await?,
        "destination workspace denial",
    )?;
    {
        let mut rules = destination_policy.rules.lock().unwrap();
        ensure!(
            rules.denied_workspace,
            "destination did not apply workspace.get denial"
        );
        rules.deny_workspace = false;
    }
    let reply = read(&mut owner, inspect, &credentials).await?;
    result(&reply, server, "workspace.inspect")?;

    let activity = route("agent.activity", json!({"agentId":agent_id, "limit":20}));
    destination_policy.rules.lock().unwrap().deny_history = true;
    refused(
        &read(&mut owner, activity.clone(), &credentials).await?,
        "history policy denial",
    )?;
    {
        let mut rules = destination_policy.rules.lock().unwrap();
        ensure!(
            rules.denied_history,
            "history check missed the resolved workspace"
        );
        rules.deny_history = false;
    }
    let reply = read(&mut owner, activity, &credentials).await?;
    let data = result(&reply, server, "agent.activity")?;
    ensure!(
        data["agentId"] == agent_id
            && data.get("workspaceId").is_none()
            && data.get("cwd").is_none()
    );

    manager_policy.checks.lock().unwrap().clear();
    {
        let mut rules = destination_policy.rules.lock().unwrap();
        rules.seen_agent = false;
        rules.revoke_manager_on_agent = true;
    }
    refused(
        &read(&mut owner, status.clone(), &credentials).await?,
        "route revoked during read",
    )?;
    ensure!(
        destination_policy.rules.lock().unwrap().seen_agent,
        "read did not reach the destination"
    );
    {
        let checks = manager_policy.checks.lock().unwrap();
        ensure!(
            checks.first().is_some_and(|(_, _, denied)| !denied)
                && checks.last().is_some_and(|(_, _, denied)| *denied),
            "manager did not recheck route authorization after the destination check"
        );
        ensure!(
            checks
                .iter()
                .all(|(origin, input, _)| *origin == Origin::Local
                    && input == &json!({"serverId":server})),
            "manager did not use the local owner and exact server selector for the route"
        );
    }
    refused(
        &read(&mut owner, status, &credentials).await?,
        "route still revoked on the next read",
    )?;

    drop(visitor);
    manager.stop(&mut owner).await?;
    destination.stop(&mut destination_owner).await?;
    let _ = stop_relay.send(());
    timeout(DEADLINE, relay_task).await???;
    Ok(())
}
