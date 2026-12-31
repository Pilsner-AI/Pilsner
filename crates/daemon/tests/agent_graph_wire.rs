//! Agent graph feeds against a real daemon socket and its durable store.
#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result, ensure};
use daemon_fixture::DaemonFixture;
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_domain::{Workspace, id};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

struct Policy;
impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, session: Option<&str>, _: &str, _: &Value) -> Result<()> {
        ensure!(
            origin != Origin::Organization || session == Some("graph-member"),
            "unknown test member"
        );
        Ok(())
    }
}

struct Wire(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Wire {
    async fn connect(url: &str, auth: Value) -> Result<Self> {
        let (ws, _) = connect_async(url).await?;
        let mut wire = Self(ws);
        wire.send(json!({
            "type":"hello","protocolVersion":1,"clientId":id("test"),"clientType":"browser","auth":auth
        })).await?;
        let status = wire.receive().await?;
        assert_eq!(status["payload"]["status"], "server_info", "{status}");
        Ok(wire)
    }

    async fn send(&mut self, frame: Value) -> Result<()> {
        self.0.send(Message::Text(frame.to_string().into())).await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<Value> {
        timeout(Duration::from_secs(10), async {
            while let Some(frame) = self.0.next().await {
                let Message::Text(text) = frame? else {
                    continue;
                };
                let frame: Value = serde_json::from_str(&text)?;
                if frame["type"] == "session" {
                    return Ok(frame["message"].clone());
                }
            }
            anyhow::bail!("memory test socket closed")
        })
        .await
        .context("waiting for memory test socket")?
    }

    async fn call(&mut self, kind: &str, mut fields: Value) -> Result<Value> {
        let request_id = id("request");
        fields["type"] = json!(kind);
        fields["requestId"] = json!(request_id);
        self.send(json!({"type":"session","message":fields}))
            .await?;
        timeout(Duration::from_secs(10), async {
            loop {
                let response = self.receive().await?;
                if response["payload"]["requestId"] == request_id {
                    return Ok(response);
                }
            }
        })
        .await
        .context("waiting for correlated memory reply")?
    }
}

fn payload(frame: &Value, response_type: &str) -> Value {
    assert_eq!(frame["type"], response_type, "{frame}");
    frame["payload"].clone()
}

fn rejected(frame: &Value) {
    assert!(
        frame["payload"]["error"].is_string(),
        "expected rejection: {frame}"
    );
}

const SUB: &str = "workspace.agent_graph.subscribe.request";
const SUB_REPLY: &str = "workspace.agent_graph.subscribe.response";
const SEND: &str = "workspace.agent_graph.message.send.request";
const UPDATE: &str = "workspace.agent_graph.update";

fn message(workspace: &str, run: &str, id: &str, timestamp: &str) -> Value {
    json!({"message":{
        "id":id,"workspaceId":workspace,"runId":run,"senderId":"local-owner","recipientId":"agent-b",
        "body":id,"idempotencyKey":id,"createdAt":timestamp
    }})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_graph_is_scoped_resumable_and_released_by_its_owner() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    init_home(&home)?;
    fs::write(home.join("config.json"), r#"{"listen":"127.0.0.1:0"}"#)?;
    let workspaces = {
        let mut db = Store::open(&home.join("data/pilsner.db"))?;
        let cwd = temp.path().to_str().unwrap();
        let project = db.register(cwd, "fixture", false)?;
        ["graph-one", "graph-other"]
            .into_iter()
            .map(|name| {
                Ok(db
                    .create_workspace(
                        name,
                        Workspace {
                            id: name.into(),
                            name: name.into(),
                            project_id: project.id.clone(),
                            cwd: cwd.into(),
                            kind: "local".into(),
                            archived: false,
                            background: false,
                        },
                    )?
                    .id)
            })
            .collect::<Result<Vec<_>>>()?
    };
    let workspace = &workspaces[0];
    let foreign = &workspaces[1];
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, Arc::new(Policy)),
    )
    .await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Wire::connect(&url, json!({"kind":"localCredential","token":token})).await?;
    let invite = payload(
        &owner
            .call(
                "workspace.collaboration.invite.create.request",
                json!({"workspaceId":workspace,"role":"viewer"}),
            )
            .await?,
        "workspace.collaboration.invite.create.response",
    );
    let mut reader =
        Wire::connect(&url, json!({"kind":"organization","token":"graph-member"})).await?;
    let accepted = payload(&reader.call("workspace.collaboration.invite.accept.request",
        json!({"invitation":invite["invitation"],"subjectId":"graph-member","subjectKind":"person"})).await?,
        "workspace.collaboration.invite.accept.response");
    rejected(&reader.call(SUB, json!({"workspaceId":foreign})).await?);

    let initial = payload(
        &reader
            .call(
                SUB,
                json!({"workspaceId":workspace,"runId":"run-one","limit":1}),
            )
            .await?,
        SUB_REPLY,
    );
    assert_eq!(initial["messages"], json!([]));
    owner
        .call(SEND, message(workspace, "other-run", "wrong-run", "2000"))
        .await?;
    owner
        .call(SEND, message(foreign, "run-one", "wrong-workspace", "2000"))
        .await?;
    let first = message(workspace, "run-one", "first", "2030");
    owner.call(SEND, first.clone()).await?;
    owner.call(SEND, first).await?;
    let update = payload(&reader.receive().await?, UPDATE);
    assert_eq!(update["subscriptionId"], initial["subscriptionId"]);
    assert_eq!(update["message"]["id"], "first");
    let cursor = &update["cursor"];
    assert!(cursor.as_str().unwrap().starts_with("g1:"));
    rejected(
        &owner
            .call(SUB, json!({"workspaceId":foreign,"after":cursor}))
            .await?,
    );
    rejected(
        &owner
            .call(
                SUB,
                json!({"workspaceId":workspace,"runId":"other-run","after":cursor}),
            )
            .await?,
    );
    // Repeated registration by the sender has no second delivery, and another
    // socket cannot release an ID that it doesn't own.
    assert!(
        timeout(Duration::from_millis(120), reader.receive())
            .await
            .is_err()
    );
    owner
        .call(
            "subscription.release.request",
            json!({"subscriptionId":initial["subscriptionId"]}),
        )
        .await?;
    owner
        .call(SEND, message(workspace, "run-one", "second", "1900"))
        .await?;
    let next = payload(&reader.receive().await?, UPDATE);
    assert_eq!(next["message"]["id"], "second");
    let next_cursor = next["cursor"].clone();
    reader
        .call(
            "subscription.release.request",
            json!({"subscriptionId":initial["subscriptionId"]}),
        )
        .await?;
    owner
        .call(SEND, message(workspace, "run-one", "third", "1890"))
        .await?;
    owner
        .call(SEND, message(workspace, "run-one", "fourth", "1870"))
        .await?;
    assert!(
        timeout(Duration::from_millis(120), reader.receive())
            .await
            .is_err()
    );
    drop(reader);

    let mut resumed =
        Wire::connect(&url, json!({"kind":"organization","token":"graph-member"})).await?;
    let page = payload(
        &resumed
            .call(
                SUB,
                json!({"workspaceId":workspace,"runId":"run-one","after":next_cursor,"limit":1}),
            )
            .await?,
        SUB_REPLY,
    );
    assert_eq!(page["messages"][0]["id"], "third");
    assert_eq!(
        payload(&resumed.receive().await?, UPDATE)["message"]["id"],
        "fourth"
    );
    let legacy = payload(
        &owner
            .call(
                SUB,
                json!({"workspaceId":workspace,"runId":"run-one","after":"2030|first","limit":1}),
            )
            .await?,
        SUB_REPLY,
    );
    assert_eq!(legacy["messages"][0]["id"], "second");
    let revoked = owner.call(
        "workspace.collaboration.membership.revoke.request",
        json!({"workspaceId":workspace,"subjectId":"graph-member","expectedRevision":accepted["membership"]["revision"]}),
    ).await?;
    payload(&revoked, "workspace.collaboration.membership.response");
    owner
        .call(
            SEND,
            message(workspace, "run-one", "private-after-revoke", "1800"),
        )
        .await?;
    let closed = payload(&resumed.receive().await?, "workspace.agent_graph.closed");
    assert_eq!(closed["subscriptionId"], page["subscriptionId"]);
    assert_eq!(closed["code"], "access_denied");
    rejected(&resumed.call(SUB, json!({"workspaceId":workspace})).await?);
    let mut done = Client::connect(&url, Auth::Local(token)).await?;
    daemon.stop(&mut done).await
}
