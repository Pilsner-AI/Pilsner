//! Owned child subscriptions must not keep a revoked parent grant.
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
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::{sleep, timeout},
};

const LIST: &str = "agent.provider_subagents.list.request";
const HISTORY: &str = "agent.provider_subagents.timeline.get.request";
const UPDATE: &str = "agent.provider_subagents.update";
const TIMELINE: &str = "fetch_agent_timeline_request";
const PRIVATE: &str = "private policy implementation detail";

#[derive(Default)]
struct Rule {
    parent: String,
    workspace: String,
    denied: Option<&'static str>,
    calls: Vec<String>,
}

#[derive(Default)]
struct Policy(Mutex<Rule>);

impl Policy {
    fn deny(&self, method: Option<&'static str>) {
        let mut rule = self.0.lock().unwrap();
        rule.denied = method;
        rule.calls.clear();
    }

    fn saw(&self, method: &str) -> bool {
        self.0
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|called| called == method)
    }
}

impl AccessPolicy for Policy {
    fn authorize(
        &self,
        origin: Origin,
        _: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        ensure!(
            origin == Origin::Local,
            "Only the local fixture owner is expected"
        );
        let mut rule = self.0.lock().unwrap();
        if !rule.parent.is_empty()
            && input["parentAgentId"] == rule.parent
            && matches!(
                method,
                LIST | HISTORY | "workspace.get" | "agent.get" | TIMELINE
            )
        {
            ensure!(
                input["id"] == rule.parent
                    && input["agentId"] == rule.parent
                    && input["workspaceId"] == rule.workspace
                    && input["provider"] == "codex",
                "Child policy received incorrect resource context"
            );
            rule.calls.push(method.into());
            ensure!(rule.denied != Some(method), "{PRIVATE}");
        }
        Ok(())
    }
}

// The Rust CLI does not negotiate projected child timelines. This fixture
// speaks the small subset of WebSocket needed to negotiate the two flags.
struct Wire(BufReader<TcpStream>);

impl Wire {
    async fn open(listen: &str, token: &str) -> Result<Self> {
        let mut stream = TcpStream::connect(listen).await?;
        let request = format!(
            "GET /ws HTTP/1.1\r\nHost: {listen}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await?;
        let mut wire = Self(BufReader::new(stream));
        let mut line = String::new();
        wire.0.read_line(&mut line).await?;
        ensure!(
            line.starts_with("HTTP/1.1 101 "),
            "WebSocket handshake refused"
        );
        loop {
            line.clear();
            ensure!(
                wire.0.read_line(&mut line).await? > 0,
                "WebSocket handshake ended"
            );
            if line == "\r\n" {
                break;
            }
        }
        wire.send(json!({
            "type":"hello","protocolVersion":1,"clientId":"provider-child-policy",
            "clientType":"browser","auth":{"kind":"localCredential","token":token},
            "capabilities":{"owned_subscriptions":true,"provider_subagents":true,"projected_subagent_timeline":true},
        }))
        .await?;
        assert_eq!(
            wire.receive().await?["message"]["payload"]["status"],
            "server_info"
        );
        Ok(wire)
    }

    async fn send(&mut self, frame: Value) -> Result<()> {
        self.frame(1, frame.to_string().as_bytes()).await
    }

    async fn frame(&mut self, opcode: u8, payload: &[u8]) -> Result<()> {
        let mask = [0x12, 0x34, 0x56, 0x78];
        let mut frame = vec![0x80 | opcode];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0xfe);
            frame.extend(u16::try_from(payload.len())?.to_be_bytes());
        }
        frame.extend(mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ mask[i % 4]),
        );
        self.0.get_mut().write_all(&frame).await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<Value> {
        timeout(Duration::from_secs(10), async {
            loop {
                let first = self.0.read_u8().await?;
                let second = self.0.read_u8().await?;
                ensure!(
                    first & 0xf0 == 0x80 && second & 0x80 == 0,
                    "Unexpected WebSocket frame"
                );
                let length = match second {
                    126 => u64::from(self.0.read_u16().await?),
                    127 => self.0.read_u64().await?,
                    len => len.into(),
                };
                ensure!(
                    length <= 1024 * 1024,
                    "Fixture WebSocket frame exceeds the limit"
                );
                let mut bytes = vec![0; usize::try_from(length)?];
                self.0.read_exact(&mut bytes).await?;
                match first & 0x0f {
                    1 => {
                        let text = std::str::from_utf8(&bytes)?;
                        ensure!(!text.contains(PRIVATE), "Daemon leaked its policy failure");
                        return Ok(serde_json::from_str(text)?);
                    }
                    9 => self.frame(10, &bytes).await?,
                    10 => {}
                    _ => anyhow::bail!("Unexpected WebSocket opcode"),
                }
            }
        })
        .await
        .context("Waiting for fixture WebSocket frame")?
    }

    async fn exchange(&mut self, message: Value, forbid_updates: bool) -> Result<Value> {
        let key = message["requestId"].clone();
        self.send(json!({"type":"session","message":message}))
            .await?;
        loop {
            let frame = self.receive().await?;
            let msg = &frame["message"];
            if forbid_updates {
                assert_ne!(
                    msg["type"], UPDATE,
                    "A revoked subscription received child data"
                );
            }
            if msg["payload"]["requestId"] == key {
                return Ok(msg.clone());
            }
        }
    }
}

fn list(parent: &str, key: &str) -> Value {
    json!({"type":LIST,"parentAgentId":parent,"requestId":key})
}

fn history(parent: &str, child: &str, key: &str) -> Value {
    json!({"type":HISTORY,"parentAgentId":parent,"subagentId":child,"requestId":key})
}

async fn send_turn(client: &mut Client, parent: &str, prompt: &str) -> Result<()> {
    client
        .request("agent.send", json!({"id":parent,"prompt":prompt}))
        .await?;
    Ok(())
}

#[tokio::test]
async fn child_reads_and_live_updates_recheck_resolved_parent_visibility() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let home = root.join("host");
    let checkout = root.join("checkout");
    fs::create_dir(&checkout)?;
    init_home(&home)?;
    let provider = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/provider_children_fixture.py")
        .canonicalize()
        .context("Disposable Codex fixture path")?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","providers":{
                "codex":{"command":"python3","args":["-B",provider],"probe":false},
                "claude":{"disabled":true},"copilot":{"disabled":true},"omp":{"disabled":true},
                "opencode":{"disabled":true},"pi":{"disabled":true},
            },
        }))?,
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let address = daemon.endpoint.listen.to_string();
    let mut client =
        Client::connect(&format!("ws://{address}/ws"), Auth::Local(token.clone())).await?;
    let workspace = client
        .request("workspace.create", json!({"cwd":checkout}))
        .await?;
    let workspace = workspace["id"]
        .as_str()
        .context("Missing fixture workspace")?;
    let parent = client
        .request(
            "agent.create",
            json!({
                "workspaceId":workspace,"provider":"codex","title":"Fixture parent",
            }),
        )
        .await?;
    let parent = parent["id"].as_str().context("Missing fixture parent")?;
    let foreign = client
        .request(
            "agent.create",
            json!({
                "workspaceId":workspace,"provider":"codex","title":"Foreign fixture parent",
            }),
        )
        .await?;
    let foreign = foreign["id"].as_str().context("Missing second parent")?;
    {
        let mut rule = policy.0.lock().unwrap();
        rule.parent = parent.into();
        rule.workspace = workspace.into();
    }
    let mut wire = Wire::open(&address, &token).await?;
    let subscription = wire.exchange(json!({
        "type":"session.events.set_subscription.request","events":[UPDATE],"requestId":"subscribe",
    }), false).await?;
    let subscription = subscription["payload"]["subscriptionId"]
        .as_str()
        .context("Missing owned subscription")?;

    assert_eq!(
        wire.exchange(list(parent, "empty"), false).await?["payload"]["subagents"],
        json!([])
    );
    send_turn(&mut client, parent, "Discover children").await?;
    let mut child = None;
    let mut epoch = None;
    let mut texts = Vec::new();
    while texts.last().is_none_or(|text| text != "Child-gamma") {
        let event = wire.receive().await?;
        let event = &event["message"];
        if event["type"] != UPDATE {
            continue;
        }
        let update = &event["payload"];
        assert_eq!(update["subscriptionId"], subscription);
        if update["kind"] == "upsert" {
            assert_eq!(update["subagent"]["parentAgentId"], parent);
            if child.is_none() {
                child = update["subagent"]["id"].as_str().map(str::to_owned);
            }
            continue;
        }
        assert_eq!(update["parentAgentId"], parent);
        if update["subagentId"].as_str() == child.as_deref() {
            assert_eq!(update["seq"], texts.len() + 1);
            let current = update["epoch"].as_str().context("Missing timeline epoch")?;
            assert!(epoch.as_deref().is_none_or(|epoch| epoch == current));
            epoch.get_or_insert_with(|| current.to_owned());
            texts.push(
                update["item"]["text"]
                    .as_str()
                    .context("Missing child text")?
                    .to_owned(),
            );
        }
    }
    assert_eq!(texts, ["Child-alpha", "Child-beta", "Child-gamma"]);
    let child = child.context("Missing child identity")?;

    let visible = wire
        .exchange(history(parent, &child, "visible"), false)
        .await?;
    assert_eq!(visible["payload"]["rows"].as_array().unwrap().len(), 3);
    assert!(visible["payload"]["error"].is_null());
    let foreign_read = wire
        .exchange(history(foreign, &child, "foreign"), false)
        .await?;
    assert_eq!(foreign_read["payload"]["rows"], json!([]));
    let safe_error = foreign_read["payload"]["error"].clone();
    assert!(safe_error.is_string());

    for method in [LIST, HISTORY, "workspace.get", "agent.get", TIMELINE] {
        policy.deny(Some(method));
        let request = if method == LIST {
            list(parent, "denied")
        } else {
            history(parent, &child, "denied")
        };
        let denied = wire.exchange(request, false).await?;
        assert_eq!(denied["payload"]["error"], safe_error);
        assert_eq!(
            denied["payload"][if method == LIST { "subagents" } else { "rows" }],
            json!([])
        );
        assert!(policy.saw(method), "A resolved {method} check is required");
    }

    // Drain the last notification from the first turn before testing revocation.
    policy.deny(Some("workspace.get"));
    wire.exchange(json!({"type":"ping","requestId":"barrier"}), false)
        .await?;
    policy.deny(Some("workspace.get"));
    send_turn(&mut client, parent, "Discover children").await?;
    // A HISTORY policy call can only be the live update here; there are no new reads.
    timeout(Duration::from_secs(10), async {
        while !policy.saw(HISTORY) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("Live timeline delivery did not recheck revoked grants")?;
    wire.exchange(json!({"type":"ping","requestId":"revoked-barrier"}), true)
        .await?;
    let post_revoke = wire
        .exchange(history(parent, &child, "revoked"), true)
        .await?;
    assert_eq!(post_revoke["payload"]["error"], safe_error);
    assert_eq!(post_revoke["payload"]["rows"], json!([]));

    policy.deny(None);
    let restored = wire
        .exchange(history(parent, &child, "restored"), false)
        .await?;
    let restored = &restored["payload"];
    assert!(restored["error"].is_null());
    assert_eq!(restored["rows"][3]["seq"], 4);
    assert_eq!(restored["rows"][3]["item"]["text"], "Child-alpha");
    drop(wire);
    daemon.stop(&mut client).await
}
