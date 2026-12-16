//! Agent reload must authorize the resolved agent before making changes.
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
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const REFRESH: &str = "refresh_agent_request";
const RELOAD: &str = "agent.reload";
const PRIVATE: &str = "private reload policy detail";
const PROVIDER: &str = r#"
import json, pathlib, sys
calls = pathlib.Path(sys.argv[1])
assert sys.argv[2:] == ['app-server']
thread = 'reload-policy-thread'
turn = 'reload-policy-turn'

def emit(**fields):
    print(json.dumps({'jsonrpc': '2.0', **fields}), flush=True)

for line in sys.stdin:
    msg = json.loads(line)
    method = msg['method']
    if method == 'initialized':
        continue
    if method == 'initialize':
        result = {'userAgent': 'codex/0.159.0'}
    elif method == 'thread/start':
        result = {'thread': {'id': thread}}
    elif method == 'turn/start':
        with calls.open('a') as log:
            print('start', file=log)
        result = {'turn': {'id': turn}}
    elif method == 'turn/interrupt':
        assert msg['params']['turnId'] == turn
        with calls.open('a') as log:
            print('interrupt', file=log)
        emit(id=msg['id'], result={})
        emit(method='turn/completed', params={
            'threadId': thread, 'turn': {'id': turn, 'status': 'interrupted'}
        })
        continue
    else:
        raise AssertionError(method)
    emit(id=msg['id'], result=result)
"#;

#[derive(Default)]
struct Policy {
    deny: Mutex<Option<&'static str>>,
    resolved: Mutex<Vec<(String, Value)>>,
}

impl Policy {
    fn deny(&self, method: &'static str) {
        self.resolved.lock().unwrap().clear();
        *self.deny.lock().unwrap() = Some(method);
    }

    fn verify_denial(&self, denied: &str, agent: &str, workspace: &str) {
        *self.deny.lock().unwrap() = None;
        let calls = std::mem::take(&mut *self.resolved.lock().unwrap());
        assert!(
            calls.iter().any(|(method, args)| {
                method == denied && args["agentId"] == agent && args["workspaceId"] == workspace
            }),
            "{denied} did not check the resolved agent: {calls:?}"
        );
    }
}

impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, _: Option<&str>, method: &str, args: &Value) -> Result<()> {
        ensure!(origin == Origin::Local, "expected local test owner");
        if matches!(
            method,
            RELOAD | "agent.get" | "agent.restore" | "agent.stop"
        ) && args["workspaceId"].is_string()
            && args["agentId"].is_string()
        {
            self.resolved
                .lock()
                .unwrap()
                .push((method.into(), args.clone()));
            ensure!(*self.deny.lock().unwrap() != Some(method), "{PRIVATE}");
        }
        Ok(())
    }
}

async fn refresh(client: &mut Client, id: &str, request_id: &str) -> Result<Value> {
    client
        .send_session(json!({"type":REFRESH,"agentId":id,"requestId":request_id}))
        .await?;
    timeout(Duration::from_secs(15), async {
        loop {
            let frame = client.recv().await?;
            let message = &frame["message"];
            if message["payload"]["requestId"] == request_id {
                return Ok(message.clone());
            }
        }
    })
    .await
    .context("wait for correlated graphical reload reply")?
}

async fn reload(client: &mut Client, id: &str) -> Result<Value> {
    client.request(RELOAD, json!({"args":{"id":id}})).await
}

async fn agent(client: &mut Client, id: &str) -> Result<Value> {
    client.request("agent.get", json!({"id":id})).await
}

async fn queue(client: &mut Client, id: &str) -> Result<Value> {
    client.request("queue.list", json!({"id":id})).await
}

fn native_calls(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(calls) => Ok(calls),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(err.into()),
    }
}

#[tokio::test]
async fn reload_checks_resolved_read_restore_and_interrupt_permissions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let home = root.join("host");
    let checkout = root.join("checkout");
    let provider = root.join("provider.py");
    let calls = root.join("native-calls");
    fs::create_dir(&checkout)?;
    fs::write(&provider, PROVIDER)?;
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0",
            "providers":{
                "codex":{"command":"/usr/bin/python3","args":["-B",provider,calls],"probe":false},
                "claude":{"disabled":true},"copilot":{"disabled":true},"opencode":{"disabled":true},
                "pi":{"disabled":true},"omp":{"disabled":true}
            }
        }))?,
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
    let workspace = client
        .request("workspace.create", json!({"cwd":checkout}))
        .await?;
    let wid = workspace["id"].as_str().context("workspace ID")?;
    let target = client
        .request(
            "agent.create",
            json!({"workspaceId":wid,"provider":"codex","title":"Reload policy fixture"}),
        )
        .await?;
    let id = target["id"].as_str().context("agent ID")?;
    let prefix = &id[..id.len() - 6];
    client.request("agent.archive", json!({"id":id})).await?;
    let archived = agent(&mut client, id).await?;
    assert_eq!(archived["archived"], true);

    for method in [RELOAD, "agent.get", "agent.restore"] {
        policy.deny(method);
        assert!(reload(&mut client, prefix).await.is_err());
        policy.verify_denial(method, id, wid);

        policy.deny(method);
        let denied = refresh(&mut client, id, "denied-archived").await?;
        policy.verify_denial(method, id, wid);
        assert_eq!(denied["type"], "rpc_error", "{denied}");
        assert!(!denied.to_string().contains(PRIVATE));
        assert_eq!(denied["payload"]["requestType"], REFRESH);
        assert_eq!(agent(&mut client, id).await?, archived);
        assert!(native_calls(&calls)?.is_empty());
    }
    let restored = reload(&mut client, prefix).await?;
    assert_eq!(
        restored,
        json!({"agentId":id,"status":"reloaded","timelineSize":0})
    );
    assert_eq!(agent(&mut client, id).await?["archived"], false);
    assert!(native_calls(&calls)?.is_empty());

    client
        .request("agent.send", json!({"id":id,"prompt":"First"}))
        .await?;
    timeout(Duration::from_secs(15), async {
        while native_calls(&calls)? != "start\n" {
            sleep(Duration::from_millis(25)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    client
        .request("agent.send", json!({"id":id,"prompt":"Keep queued"}))
        .await?;
    let pending = queue(&mut client, id).await?;
    assert_eq!(pending.as_array().context("pending messages")?.len(), 1);
    assert_eq!(pending[0]["held"], false);

    for (i, invalid) in [prefix, "agt_ffffffffffffffffffffffffffffffff"]
        .into_iter()
        .enumerate()
    {
        let reply = refresh(&mut client, invalid, &format!("invalid-{i}")).await?;
        assert_eq!(reply["type"], "rpc_error", "{reply}");
        assert_eq!(reply["payload"]["code"], "agent_refresh_failed");
        assert_eq!(reply["payload"]["requestType"], REFRESH);
    }
    policy.deny("agent.stop");
    assert!(reload(&mut client, id).await.is_err());
    policy.verify_denial("agent.stop", id, wid);

    policy.deny("agent.stop");
    let denied = refresh(&mut client, id, "denied-running").await?;
    policy.verify_denial("agent.stop", id, wid);
    assert_eq!(denied["type"], "rpc_error", "{denied}");
    assert_eq!(queue(&mut client, id).await?, pending);
    assert_eq!(agent(&mut client, id).await?["status"], "running");
    assert_eq!(native_calls(&calls)?, "start\n");

    let refreshed = refresh(&mut client, id, "allowed-running").await?;
    assert_eq!(
        refreshed,
        json!({"type":"status","payload":{
            "agentId":id,"status":"agent_refreshed","requestId":"allowed-running","timelineSize":1
        }})
    );
    let held = queue(&mut client, id).await?;
    assert_eq!(held.as_array().context("held messages")?.len(), 1);
    assert_eq!(held[0]["id"], pending[0]["id"]);
    assert_eq!(held[0]["held"], true);
    assert_eq!(native_calls(&calls)?, "start\ninterrupt\n");
    daemon.stop(&mut client).await
}
