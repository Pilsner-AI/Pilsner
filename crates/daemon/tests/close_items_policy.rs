//! Bulk close must authorize each resolved resource before changing it.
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
use pilsner_terminal::{CreateTerminal, TerminalClient, WorkerDescriptor};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

const BATCH: &str = "close_items_request";
const PRIVATE: &str = "private bulk close fixture detail";
const AGENT_ALIASES: [&str; 4] = [
    "workspace.get",
    "agent.get",
    "agent.archive",
    "archive_agent_request",
];
const TERMINAL_ALIASES: [&str; 2] = ["kill_terminal_request", "terminal.close"];

#[derive(Default)]
struct Policy {
    denied: Mutex<BTreeSet<(&'static str, String)>>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl AccessPolicy for Policy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        ensure!(origin == Origin::Local, "expected a fixture owner");
        if method == BATCH || AGENT_ALIASES.contains(&method) || TERMINAL_ALIASES.contains(&method)
        {
            self.calls
                .lock()
                .unwrap()
                .push((method.into(), input.clone()));
            let workspace = input["workspaceId"].as_str().unwrap_or_default();
            ensure!(
                !self
                    .denied
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(alias, scope)| { *alias == method && scope == workspace }),
                "{PRIVATE}"
            );
        }
        Ok(())
    }
}

async fn workspace(client: &mut Client, cwd: &Path) -> Result<String> {
    let row = client
        .request("workspace.create", json!({"cwd":cwd}))
        .await?;
    Ok(row["id"].as_str().context("missing workspace ID")?.into())
}

async fn agent(client: &mut Client, workspace: &str) -> Result<String> {
    let row = client
        .request(
            "agent.create",
            json!({
                "workspaceId":workspace, "provider":"codex", "title":PRIVATE,
            }),
        )
        .await?;
    Ok(row["id"].as_str().context("missing agent ID")?.into())
}

async fn terminal(
    worker: &TerminalClient,
    home: &Path,
    cwd: &Path,
    workspace: &str,
) -> Result<String> {
    let row = worker
        .create_bound(
            CreateTerminal {
                default_colors: None,
                cwd: cwd.into(),
                program: "/bin/sh".into(),
                args: vec!["-i".into()],
                env: [
                    ("HOME".into(), home.to_string_lossy().into_owned()),
                    ("ENV".into(), "/dev/null".into()),
                ]
                .into(),
                rows: 24,
                cols: 80,
            },
            workspace,
            None,
        )
        .await?;
    Ok(row.id)
}

async fn close(
    client: &mut Client,
    id: &str,
    agents: &[String],
    terminals: &[String],
) -> Result<Value> {
    client
        .send_session(json!({
            "type":BATCH, "requestId":id, "agentIds":agents, "terminalIds":terminals,
        }))
        .await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            if message["payload"]["requestId"] == id {
                ensure!(
                    !message.to_string().contains(PRIVATE),
                    "private policy detail leaked"
                );
                return Ok(message.clone());
            }
        }
    })
    .await?
}

#[tokio::test]
async fn batch_close_requires_each_individual_alias_on_its_resolved_scope() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let home = root.join("home");
    init_home(&home)?;
    let providers: Map<String, Value> = ["codex", "claude", "copilot", "omp", "opencode", "pi"]
        .into_iter()
        .map(|name| (name.into(), json!({"disabled":true,"probe":false})))
        .collect();
    fs::write(
        home.join("config.json"),
        json!({"listen":"127.0.0.1:0", "providers":providers}).to_string(),
    )?;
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

    let record = home.join("runtime/worker.json");
    let worker_record = record.clone();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let worker_task = tokio::spawn(async move {
        pilsner_terminal::serve_worker(&worker_record, async {
            let _ = stopped.await;
        })
        .await
    });
    let result = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !record.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let worker = TerminalClient::connect(WorkerDescriptor::read(&record)?).await?;
        let public = root.join("allowed");
        fs::create_dir(&public)?;
        let allowed_ws = workspace(&mut client, &public).await?;
        let allowed_agent = agent(&mut client, &allowed_ws).await?;
        let allowed_terminal = terminal(&worker, &home, &public, &allowed_ws).await?;
        let unrelated = agent(&mut client, &allowed_ws).await?;

        let mut denied_agents = Vec::new();
        for (index, alias) in AGENT_ALIASES.into_iter().enumerate() {
            let cwd = root.join(format!("{PRIVATE} agent {index}"));
            fs::create_dir(&cwd)?;
            let ws = workspace(&mut client, &cwd).await?;
            let id = agent(&mut client, &ws).await?;
            denied_agents.push((alias, ws, id));
        }
        let mut denied_terminals = Vec::new();
        for (index, alias) in TERMINAL_ALIASES.into_iter().enumerate() {
            let cwd = root.join(format!("{PRIVATE} terminal {index}"));
            fs::create_dir(&cwd)?;
            let ws = workspace(&mut client, &cwd).await?;
            let id = terminal(&worker, &home, &cwd, &ws).await?;
            denied_terminals.push((alias, ws, id, cwd));
        }

        policy.calls.lock().unwrap().clear();
        policy.denied.lock().unwrap().insert((BATCH, String::new()));
        let admission = close(
            &mut client,
            "deny-admission",
            std::slice::from_ref(&allowed_agent),
            std::slice::from_ref(&allowed_terminal),
        )
        .await?;
        assert_eq!(
            admission,
            json!({"type":"rpc_error","payload":{
                "requestId":"deny-admission","requestType":BATCH,"code":"access_denied",
                "error":"Batch close is unavailable for this session.",
            }})
        );
        {
            let calls = policy.calls.lock().unwrap();
            assert!(!calls.is_empty() && calls.iter().all(|(name, _)| name == BATCH));
        }
        assert!(
            client
                .request("agent.get", json!({"id":allowed_agent}))
                .await?["archivedAt"]
                .is_null()
        );
        assert!(
            worker
                .list()
                .await?
                .iter()
                .any(|row| row.id == allowed_terminal && row.exit_code.is_none())
        );

        {
            let mut deny = policy.denied.lock().unwrap();
            deny.clear();
            deny.extend(
                denied_agents
                    .iter()
                    .map(|(alias, ws, _)| (*alias, ws.clone())),
            );
            deny.extend(
                denied_terminals
                    .iter()
                    .map(|(alias, ws, _, _)| (*alias, ws.clone())),
            );
        }
        policy.calls.lock().unwrap().clear();
        let mut agents = vec![allowed_agent.clone()];
        agents.extend(denied_agents.iter().map(|(_, _, id)| id.clone()));
        let mut terminals = vec![allowed_terminal.clone()];
        terminals.extend(denied_terminals.iter().map(|(_, _, id, _)| id.clone()));
        let reply = close(&mut client, "mixed", &agents, &terminals).await?;
        let stamp = reply["payload"]["agents"][0]["archivedAt"]
            .as_str()
            .context("missing archive timestamp")?;
        chrono::DateTime::parse_from_rfc3339(stamp)?;
        assert_eq!(
            reply,
            json!({"type":"close_items_response","payload":{
                "requestId":"mixed", "agents":[{"agentId":allowed_agent,"archivedAt":stamp}],
                "terminals":terminals.iter().enumerate().map(|(i, id)|
                    json!({"terminalId":id,"success":i == 0})).collect::<Vec<_>>(),
            }})
        );

        {
            let calls = policy.calls.lock().unwrap();
            for (alias, ws, id) in &denied_agents {
                let scope = if *alias == "workspace.get" {
                    json!({"id":ws,"workspaceId":ws})
                } else {
                    json!({"id":id,"agentId":id,"workspaceId":ws})
                };
                assert!(
                    calls
                        .iter()
                        .any(|(method, input)| method.as_str() == *alias && *input == scope),
                    "agent alias {alias} did not see its canonical scope"
                );
            }
            for (alias, ws, id, cwd) in &denied_terminals {
                let scope = json!({"id":id,"terminalId":id,"workspaceId":ws,"cwd":cwd});
                assert!(
                    calls
                        .iter()
                        .any(|(method, input)| method.as_str() == *alias && *input == scope),
                    "terminal alias {alias} did not see its worker scope"
                );
            }
        }
        policy.denied.lock().unwrap().clear();
        for (_, _, id) in &denied_agents {
            assert!(client.request("agent.get", json!({"id":id})).await?["archivedAt"].is_null());
        }
        assert!(
            client.request("agent.get", json!({"id":unrelated})).await?["archivedAt"].is_null()
        );
        assert_eq!(
            client
                .request("agent.get", json!({"id":allowed_agent}))
                .await?["archivedAt"],
            stamp
        );
        assert_eq!(
            worker
                .list()
                .await?
                .into_iter()
                .filter(|row| row.exit_code.is_none())
                .map(|row| row.id)
                .collect::<BTreeSet<_>>(),
            denied_terminals
                .into_iter()
                .map(|(_, _, id, _)| id)
                .collect::<BTreeSet<_>>(),
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let _ = stop.send(());
    worker_task.await??;
    result?;
    daemon.stop(&mut client).await
}
