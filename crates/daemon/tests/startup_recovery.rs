#![cfg(unix)]
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{backup_database, init_home, restore_database, serve};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tokio::time::{sleep, timeout};

async fn host(home: &Path) -> Result<(DaemonFixture, Client)> {
    let daemon = DaemonFixture::start(home, serve(home.to_owned(), None, None)).await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let client = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(token),
    )
    .await?;
    Ok((daemon, client))
}

async fn session(client: &mut Client, request: Value) -> Result<Value> {
    let id = request["requestId"].clone();
    client.send_session(request).await?;
    timeout(Duration::from_secs(10), async {
        loop {
            let frame = client.recv().await?;
            if frame["message"]["payload"]["requestId"] == id {
                return Ok(frame["message"].clone());
            }
        }
    })
    .await?
}

async fn logs(client: &mut Client, id: &Value, text: &str) -> Result<Vec<Value>> {
    timeout(Duration::from_secs(15), async {
        loop {
            let rows = client.request("agent.logs", json!({"id":id})).await?;
            let rows = rows.as_array().unwrap();
            if rows.iter().any(|row| row["data"]["text"] == text) {
                return Ok(rows.clone());
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?
}

const FIXTURE: &str = r#"
import json, sys
last_prompt=""
for line in sys.stdin:
    m=json.loads(line)
    if 'id' not in m: continue
    method=m['method']
    p=m.get('params', {})
    params={'threadId':'fixture-thread','turnId':'fixture-turn'}
    def emit(value):
        print(json.dumps(value), flush=True)
    result={}
    if method=='initialize': result={'userAgent':'codex/0.159.0'}
    if method in ('thread/start','thread/resume'):
        result={'thread':{'id':p.get('threadId','fixture-thread')}}
    if method=='turn/start': result={'turn':{'id':'fixture-turn'}}
    emit({'id':m['id'],'result':result})
    if method=='turn/start':
        text=p['input'][0]['text']
        last_prompt=text
        emit({'method':'item/agentMessage/delta','params':dict(params,delta='Native progress')})
        if text=='Busy with tool':
            emit({'method':'item/started','params':dict(params,item={'id':'tool','type':'commandExecution','status':'inProgress'})})
            emit({'method':'item/agentMessage/delta','params':dict(params,delta='Tool observed')})
        if text=='Fresh restart prompt':
            emit({'method':'item/agentMessage/delta','params':dict(params,delta='Confirmed fresh prompt')})
            emit({'method':'turn/completed','params':dict(params,turn={'id':'fixture-turn','status':'completed'})})
    if method=='turn/interrupt' and last_prompt!='Unconfirmed interruption':
        emit({'method':'turn/completed','params':dict(params,turn={'id':'fixture-turn','status':'interrupted'})})
"#;

#[tokio::test]
async fn graceful_recovery_only_sends_a_new_scoped_prompt_once() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let home = directory.path().join("host");
    let trusted = directory.path().join("trusted");
    let other = directory.path().join("other");
    fs::create_dir(&trusted)?;
    fs::create_dir(&other)?;
    init_home(&home)?;
    let script = directory.path().join("synthetic.py");
    fs::write(&script, FIXTURE)?;
    let config_path = home.join("config.json");
    let mut config = json!({
      "listen":"127.0.0.1:0",
      "providers":{"codex":{"command":"/usr/bin/python3","args":[script],"probe":false}},
    });
    fs::write(&config_path, serde_json::to_vec(&config)?)?;
    let (daemon, mut client) = host(&home).await?;
    let settings = session(
        &mut client,
        json!({"type":"get_daemon_config_request","requestId":"read-default"}),
    )
    .await?;
    assert_eq!(settings["payload"]["config"]["resumeOnStartup"], false);
    let invalid = session(&mut client, json!({"type":"set_daemon_config_request","requestId":"blank","config":{"resumePrompt":"  "}})).await?;
    assert_eq!(invalid["payload"]["code"], "invalid_request");
    let make = |cwd: &Path| json!({"cwd":cwd,"provider":"codex"});
    let eligible = client.request("agent.create", make(&trusted)).await?;
    let held = client.request("agent.create", make(&trusted)).await?;
    let tooling = client.request("agent.create", make(&trusted)).await?;
    let untrusted = client.request("agent.create", make(&other)).await?;
    let unconfirmed = client.request("agent.create", make(&trusted)).await?;
    config["trustedWorkspaces"] = json!([eligible["workspaceId"]]);
    fs::write(&config_path, serde_json::to_vec(&config)?)?;
    client.request("reload", json!({})).await?;
    let settings = session(&mut client, json!({"type":"set_daemon_config_request","requestId":"enable","config":{"resumeOnStartup":true,"resumePrompt":"Fresh restart prompt"}})).await?;
    assert_eq!(settings["type"], "set_daemon_config_response", "{settings}");
    for (agent, text, progress) in [
        (&eligible, "Original eligible prompt", "Native progress"),
        (&held, "Has queued work", "Native progress"),
        (&tooling, "Busy with tool", "Tool observed"),
        (&untrusted, "Untrusted work", "Native progress"),
        (&unconfirmed, "Unconfirmed interruption", "Native progress"),
    ] {
        client
            .request("agent.send", json!({"id":agent["id"],"prompt":text}))
            .await?;
        logs(&mut client, &agent["id"], progress)
            .await
            .with_context(|| format!("waiting for {text}: {agent}"))?;
    }
    client
        .request(
            "agent.send",
            json!({"id":held["id"],"prompt":"Do not replay","activeTurnBehavior":"queue"}),
        )
        .await?;
    daemon.stop(&mut client).await?;

    let (daemon, mut client) = host(&home).await?;
    let rows = logs(&mut client, &eligible["id"], "Confirmed fresh prompt")
        .await
        .context("waiting for fresh recovery prompt")?;
    let prompts = rows
        .iter()
        .filter(|row| row["kind"] == "user_message")
        .map(|row| row["data"]["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        prompts,
        ["Original eligible prompt", "Fresh restart prompt"]
    );
    for agent in [&held, &tooling, &untrusted, &unconfirmed] {
        let rows = client
            .request("agent.logs", json!({"id":agent["id"]}))
            .await?;
        assert!(
            !rows
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["data"]["text"] == "Fresh restart prompt")
        );
    }
    let pending = client
        .request("queue.list", json!({"id":held["id"]}))
        .await?;
    assert_eq!(pending[0]["prompt"], "Do not replay");
    assert_eq!(pending[0]["held"], true);
    daemon.stop(&mut client).await?;

    let (daemon, mut client) = host(&home).await?;
    let rows = client
        .request("agent.logs", json!({"id":eligible["id"]}))
        .await?;
    assert_eq!(
        rows.as_array()
            .unwrap()
            .iter()
            .filter(|row| row["data"]["text"] == "Fresh restart prompt")
            .count(),
        1
    );
    daemon.stop(&mut client).await?;

    let snapshot = backup_database(&home)?;
    let restored = directory.path().join("restored");
    init_home(&restored)?;
    fs::copy(&config_path, restored.join("config.json"))?;
    fs::copy(
        home.join("restart-recovery.json"),
        restored.join("restart-recovery.json"),
    )?;
    fs::copy(
        home.join("runtime/local-credential"),
        restored.join("runtime/local-credential"),
    )?;
    restore_database(&restored, Path::new(snapshot["path"].as_str().unwrap()))?;
    let (daemon, mut client) = host(&restored).await?;
    let settings = session(
        &mut client,
        json!({"type":"get_daemon_config_request","requestId":"after-restore"}),
    )
    .await?;
    assert_eq!(settings["payload"]["config"]["resumeOnStartup"], false);
    assert!(settings["payload"]["config"]["resumePrompt"].is_null());
    daemon.stop(&mut client).await
}
