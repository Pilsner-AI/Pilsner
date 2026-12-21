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
use pilsner_host_links::{Owner, Registry, RelayEndpoint, Scope};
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
const QUEUE: &str = "mcp.host.queue";
const QUEUE_ROUTE: &str = "hosts.route.queue";
const BLOCK: &str = "Hold the synthetic turn";
const PROMPT: &str = "paired-mcp-fixture-private-queued-prompt";
const PASSWORD: &str = "paired-mcp-fixture-password";
const POLICY_ERROR: &str = "paired-mcp-fixture-private-policy-error";
const TITLE: &str = "Paired MCP fixture";
const PRIVATE_DATA: &str = "paired-mcp-fixture-private-metadata";
const DEADLINE: Duration = Duration::from_secs(20);

struct ManagerPolicy {
    server: String,
    revoked: Arc<AtomicBool>,
    checks: Mutex<Vec<(Origin, Value, bool)>>,
    queue_revoked: Arc<AtomicBool>,
    queue_checks: Mutex<Vec<(Origin, Value, bool)>>,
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
        if method == QUEUE_ROUTE {
            let revoked = self.queue_revoked.load(Ordering::SeqCst);
            self.queue_checks
                .lock()
                .unwrap()
                .push((origin, input.clone(), revoked));
            ensure!(
                origin == Origin::Local && input["serverId"] == self.server,
                "{POLICY_ERROR}"
            );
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
    revoke_manager_on_send: bool,
    sends: usize,
}

struct DestinationPolicy {
    rules: Mutex<DestinationRules>,
    manager_revoked: Arc<AtomicBool>,
    queue_revoked: Arc<AtomicBool>,
}

impl AccessPolicy for DestinationPolicy {
    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        if origin == Origin::Device && method == "agent.send" && input["prompt"] == PROMPT {
            let mut rules = self.rules.lock().unwrap();
            ensure!(
                session == Some(rules.device.as_str())
                    && input["agentId"] == rules.agent
                    && input["workspaceId"] == rules.workspace
                    && input["activeTurnBehavior"] == "queue",
                "{POLICY_ERROR}"
            );
            rules.sends += 1;
            if rules.revoke_manager_on_send {
                self.queue_revoked.store(true, Ordering::SeqCst);
            }
        }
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
    host_rpc(
        client,
        ACTION,
        &uuid::Uuid::new_v4().to_string(),
        args,
        credentials,
    )
    .await
}

async fn host_rpc(
    client: &mut Client,
    action: &str,
    key: &str,
    args: Value,
    credentials: &[&str],
) -> Result<Value> {
    let reply = correlated(
        client,
        json!({"type":"pilsner.request","action":action,"args":args,"idempotencyKey":key}),
    )
    .await?;
    let encoded = reply.to_string();
    for private in [
        POLICY_ERROR,
        PRIVATE_DATA,
        PASSWORD,
        PROMPT,
        key,
        "pilsner-invite-v1.",
    ]
    .iter()
    .chain(credentials)
    {
        ensure!(
            !encoded.contains(private),
            "paired RPC exposed a private value"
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
async fn paired_mcp_enforces_manager_and_destination_policy() -> Result<()> {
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

    let provider =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/sdk_paired_send_journey.py");
    let providers = ["claude", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.into(), json!({"disabled":true,"probe":false})))
        .chain([(
            "codex".into(),
            json!({"command":"python3","probe":false,
            "args":["-B",provider,"--provider",dir.path()]}),
        )])
        .collect::<serde_json::Map<_, _>>();
    configure(
        &destination_home,
        json!({"relayUrl":relay_url,"providers":providers}),
    )?;
    configure(&manager_home, json!({"passwordFile":password_file}))?;
    let revoked = Arc::new(AtomicBool::new(false));
    let queue_revoked = Arc::new(AtomicBool::new(false));
    let destination_policy = Arc::new(DestinationPolicy {
        rules: Mutex::default(),
        manager_revoked: revoked.clone(),
        queue_revoked: queue_revoked.clone(),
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
        queue_revoked: queue_revoked.clone(),
        queue_checks: Mutex::default(),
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

    revoked.store(false, Ordering::SeqCst);
    destination_policy
        .rules
        .lock()
        .unwrap()
        .revoke_manager_on_agent = false;
    let queue_args = json!({"serverId":server,"agentId":agent_id,"prompt":PROMPT,
        "activeTurnBehavior":"queue"});
    let key = format!("mcp-v1-{}", "a".repeat(64));
    refused(
        &host_rpc(&mut owner, QUEUE, &key, queue_args.clone(), &credentials).await?,
        "Observe queue",
    )?;
    ensure!(
        destination_policy.rules.lock().unwrap().sends == 0,
        "Observe reached queue admission"
    );

    let issuer = Owner::open(&destination_home.join("identities/links"), server)?;
    let interact_token = issuer.invite(
        &RelayEndpoint::parse(&relay_url)?,
        Scope::Interact,
        DEADLINE,
    )?;
    let interact = timeout(
        DEADLINE,
        registry.pair(&interact_token, "MCP queue fixture"),
    )
    .await?
    .map_err(|_| anyhow::anyhow!("Interact pairing failed"))?;
    ensure!(
        interact.id == *server && interact.scope == Scope::Interact,
        "unexpected queue pairing"
    );
    destination_policy
        .rules
        .lock()
        .unwrap()
        .device
        .clone_from(&interact.device_id);
    let credentials = [
        credentials.as_slice(),
        &[interact_token.as_str(), interact.device_id.as_str()],
    ]
    .concat();

    queue_revoked.store(true, Ordering::SeqCst);
    refused(
        &host_rpc(&mut owner, QUEUE, &key, queue_args.clone(), &credentials).await?,
        "queue denied before handoff",
    )?;
    ensure!(
        destination_policy.rules.lock().unwrap().sends == 0,
        "early denial reached queue admission"
    );

    queue_revoked.store(false, Ordering::SeqCst);
    destination_owner
        .request("agent.send", json!({"id":agent_id,"prompt":BLOCK}))
        .await?;
    let journal = dir.path().join("turns.jsonl");
    timeout(DEADLINE, async {
        while !journal.metadata().is_ok_and(|meta| meta.len() > 0) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("synthetic turn did not start")?;
    manager_policy.queue_checks.lock().unwrap().clear();
    destination_policy
        .rules
        .lock()
        .unwrap()
        .revoke_manager_on_send = true;
    refused(
        &host_rpc(&mut owner, QUEUE, &key, queue_args.clone(), &credentials).await?,
        "queue denied after handoff",
    )?;
    {
        let checks = manager_policy.queue_checks.lock().unwrap();
        let scope = json!({"serverId":server,"agentId":agent_id,"activeTurnBehavior":"queue"});
        ensure!(
            checks.first().is_some_and(|(_, _, denied)| !denied)
                && checks.last().is_some_and(|(_, _, denied)| *denied)
                && checks
                    .iter()
                    .all(|(origin, input, _)| *origin == Origin::Local && input == &scope),
            "manager did not recheck the exact queue scope after handoff"
        );
    }
    ensure!(
        destination_policy.rules.lock().unwrap().sends == 1,
        "destination did not check queue admission"
    );
    let pending = destination_owner
        .request("queue.list", json!({"id":agent_id}))
        .await?;
    ensure!(
        pending.as_array().is_some_and(|rows| rows.len() == 1) && pending[0]["held"] == false,
        "destination did not persist one unheld prompt"
    );

    refused(
        &host_rpc(&mut owner, QUEUE, &key, queue_args.clone(), &credentials).await?,
        "uncertain queue still denied",
    )?;
    destination_policy
        .rules
        .lock()
        .unwrap()
        .revoke_manager_on_send = false;
    queue_revoked.store(false, Ordering::SeqCst);
    let reply = host_rpc(&mut owner, QUEUE, &key, queue_args, &credentials).await?;
    let receipt = result(&reply, server, QUEUE)?;
    ensure!(
        receipt["success"] == true
            && receipt["agentId"] == agent_id
            && receipt["activeTurnBehavior"] == "queue"
            && receipt["deliveryStatus"] == "queued"
            && receipt["messageId"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
            && receipt["guidance"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
        "exact retry did not return a queue receipt"
    );
    let after = destination_owner
        .request("queue.list", json!({"id":agent_id}))
        .await?;
    ensure!(pending == after, "retry changed the destination queue");

    fs::write(dir.path().join("release-blocker"), [])?;
    timeout(DEADLINE, async {
        loop {
            let timeline = destination_owner
                .request("agent.logs", json!({"id":agent_id}))
                .await?;
            let events = timeline.as_array().context("missing fixture timeline")?;
            let prompts: Vec<_> = events
                .iter()
                .filter(|item| item["kind"] == "user_message")
                .filter_map(|item| item["data"]["text"].as_str())
                .collect();
            ensure!(
                prompts.len() <= 2,
                "retry produced a duplicate destination user message"
            );
            if prompts == [BLOCK, PROMPT] {
                let agent = destination_owner
                    .request("agent.get", json!({"id":agent_id}))
                    .await?;
                if agent["status"] == "idle" {
                    return Ok::<_, anyhow::Error>(());
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("queued synthetic prompt did not complete")??;

    drop(visitor);
    manager.stop(&mut owner).await?;
    destination.stop(&mut destination_owner).await?;
    let _ = stop_relay.send(());
    timeout(DEADLINE, relay_task).await???;
    Ok(())
}
