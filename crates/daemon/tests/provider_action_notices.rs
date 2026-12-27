#![cfg(unix)]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{init_home, serve};
use serde_json::{Value, json};
use std::{fs, time::Duration};
use tokio::time::{sleep, timeout};

const PROVIDER: &str = r#"
import json, pathlib, sys
started = pathlib.Path(sys.argv[1])
assert sys.argv[2:] == ['app-server']
model = None
for line in sys.stdin:
    message = json.loads(line)
    method = message['method']
    if method == 'initialized':
        continue
    if method == 'initialize':
        result = {'userAgent': 'codex/0.159.0'}
    elif method == 'thread/start':
        model = message['params']['model']
        result = {'thread': {'id': 'notice-fixture-thread'}}
    elif method == 'turn/start':
        started.write_text(message['params'].get('model') or model)
        result = {'turn': {'id': 'notice-fixture-turn'}}
    else:
        raise AssertionError(method)
    print(json.dumps({'jsonrpc': '2.0', 'id':message['id'], 'result':result}), flush=True)
"#;

async fn set_model(
    client: &mut Client,
    agent: &str,
    model: &str,
    id: &str,
) -> Result<(Value, Value)> {
    let request = json!({"type":"set_agent_model_request","agentId":agent,"modelId":model,
        "expectedProvider":"codex","requestId":id});
    client.send_session(request.clone()).await?;
    let response = timeout(Duration::from_secs(15), async {
        loop {
            let reply = client.recv().await?;
            if reply["message"]["payload"]["requestId"] == id {
                return Ok::<_, anyhow::Error>(reply);
            }
        }
    })
    .await??;
    assert_eq!(response["message"]["type"], "set_agent_model_response");
    assert_eq!(response["message"]["payload"]["agentId"], agent);
    Ok((json!({"type":"session","message":request}), response))
}

#[tokio::test]
async fn settings_notices_follow_real_provider_state() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = scratch.path().join("home");
    let project = scratch.path().join("project");
    let provider = scratch.path().join("provider.py");
    let started = scratch.path().join("native-model");
    fs::create_dir(&project)?;
    fs::write(&provider, PROVIDER)?;
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0",
            "providers":{
                "codex":{"command":"/usr/bin/python3","args":["-B",provider,started],"probe":false,
                    "models":[{"id":"fixture-old"},{"id":"fixture-new"}]},
                "claude":{"disabled":true},"copilot":{"disabled":true},"opencode":{"disabled":true},
                "pi":{"disabled":true},"omp":{"disabled":true}
            }
        }))?,
    )?;
    let daemon = DaemonFixture::start(&home, serve(home.clone(), None, None)).await?;
    let mut client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let workspace = client
        .request("workspace.create", json!({"cwd":project}))
        .await?;
    let agent = client
        .request(
            "agent.create",
            json!({"workspaceId":workspace["id"],"provider":"codex",
            "model":"fixture-old","title":"Provider action notice fixture"}),
        )
        .await?;
    let id = agent["id"].as_str().context("missing agent ID")?;
    let (change, info) = set_model(&mut client, id, "fixture-new", "saved").await?;
    assert_eq!(info["message"]["payload"]["accepted"], true);
    assert_eq!(info["message"]["payload"]["error"], Value::Null);
    assert_eq!(info["message"]["payload"]["notice"]["type"], "info");
    let (duplicate, unchanged) = set_model(&mut client, id, "fixture-new", "unchanged").await?;
    assert_eq!(unchanged["message"]["payload"]["accepted"], true);
    assert_eq!(unchanged["message"]["payload"]["notice"], Value::Null);
    client
        .request("agent.send", json!({"id":id,"prompt":"Hold this turn"}))
        .await?;
    timeout(Duration::from_secs(15), async {
        while !started.is_file() {
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await?;
    assert_eq!(fs::read_to_string(started)?, "fixture-new");
    let (blocked, warning) = set_model(&mut client, id, "fixture-old", "active").await?;
    assert_eq!(warning["message"]["payload"]["accepted"], false);
    assert_eq!(warning["message"]["payload"]["notice"]["type"], "warning");
    assert_eq!(
        warning["message"]["payload"]["error"],
        warning["message"]["payload"]["notice"]["message"]
    );
    let stored = client.request("agent.get", json!({"id":id})).await?;
    assert_eq!(stored["model"], "fixture-new");
    assert_eq!(stored["status"], "running");
    if let Some(path) = std::env::var_os("PILSNER_PROVIDER_NOTICE_CAPTURE") {
        fs::write(
            path,
            serde_json::to_vec(&[[change, info], [duplicate, unchanged], [blocked, warning]])?,
        )?;
    }
    daemon.stop(&mut client).await
}
