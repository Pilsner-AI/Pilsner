#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result};
use daemon_fixture::DaemonFixture;
use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client};
use pilsner_daemon::{init_home, serve};
use serde_json::{Value, json};
use std::{fs, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

type Peer = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send(peer: &mut Peer, message: Value) -> Result<()> {
    peer.send(Message::Text(
        json!({"type":"session","message":message})
            .to_string()
            .into(),
    ))
    .await?;
    Ok(())
}

async fn recv(peer: &mut Peer, kind: &str) -> Result<Value> {
    timeout(Duration::from_secs(5), async {
        loop {
            let frame: Value =
                serde_json::from_str(peer.next().await.context("socket closed")??.to_text()?)?;
            if frame["message"]["type"] == kind {
                return Ok(frame);
            }
        }
    })
    .await?
}

async fn owner_reply(owner: &mut Client, id: &str) -> Result<Value> {
    timeout(Duration::from_secs(5), async {
        loop {
            let frame = owner.recv().await?;
            if frame["message"]["payload"]["requestId"] == id {
                return Ok(frame);
            }
        }
    })
    .await?
}

async fn desktop(url: &str, owner: &mut Client) -> Result<Peer> {
    owner.send_session(json!({"type":"pilsner.request","requestId":"ticket","action":"desktop.ticket","args":{}})).await?;
    let issued = owner_reply(owner, "ticket").await?;
    let ticket = issued["message"]["payload"]["result"]["ticket"]
        .as_str()
        .context("no ticket")?;
    let (mut peer, _) = connect_async(url).await?;
    peer.send(Message::Text(json!({"type":"hello","clientId":"fixture-desktop","clientType":"browser","protocolVersion":1,
        "capabilities":{"owned_subscriptions":true},"auth":{"kind":"localCredential","token":ticket}}).to_string().into())).await?;
    recv(&mut peer, "status").await?;
    Ok(peer)
}

#[tokio::test]
async fn browser_inventory_uses_ticket_socket_and_workspace() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let project = temp.path().join("project");
    fs::create_dir(&project)?;
    init_home(&home)?;
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0", "providers":{"mock":{"adapter":"mock","probe":false}}
        }))?,
    )?;
    let daemon = DaemonFixture::start(&home, serve(home.clone(), None, None)).await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let token = fs::read_to_string(home.join("runtime/local-credential"))?;
    let mut owner = Client::connect(&url, Auth::Local(token)).await?;
    let workspace = owner
        .request("workspace.create", json!({"cwd":project}))
        .await?;
    let workspace = workspace["id"].as_str().context("no workspace")?;
    let register = json!({"type":"browser.host.register.request","requestId":"registration","hostKind":"desktop fixture","supportedCommands":["list_tabs"]});
    owner.send_session(register.clone()).await?;
    assert_eq!(
        owner_reply(&mut owner, "registration").await?["message"]["payload"]["code"],
        "forbidden"
    );
    let mut host = desktop(&url, &mut owner).await?;
    let mut sibling = desktop(&url, &mut owner).await?;
    let browser = uuid::Uuid::new_v4();
    let snapshot = |id| {
        json!({"type":"browser.automation.request","requestId":id,"workspaceId":workspace,
        "command":{"command":"snapshot","args":{"browserId":browser}}})
    };
    send(&mut sibling, snapshot("forbidden")).await?;
    let denied = recv(&mut sibling, "rpc_error").await?;
    assert_eq!(denied["message"]["payload"]["code"], "forbidden");
    send(&mut host, register.clone()).await?;
    let accepted = recv(&mut host, "browser.host.register.response").await?;
    let subscription = &accepted["message"]["payload"]["subscriptionId"];
    let list =
        |id| json!({"type":"browser.tabs.list.request","requestId":id,"workspaceId":workspace});
    owner.send_session(list("query")).await?;
    let execute = recv(&mut host, "browser.automation.execute.request").await?;
    assert_eq!(execute["message"]["subscriptionId"], *subscription);
    assert_eq!(execute["message"]["workspaceId"], workspace);
    assert_eq!(execute["message"]["command"]["command"], "list_tabs");
    let result = json!({"type":"browser.automation.execute.response","payload":{
        "requestId":execute["message"]["requestId"],"ok":true,"result":{"command":"list_tabs","tabs":[
            {"browserId":uuid::Uuid::new_v4(),"workspaceId":"unrelated","title":"Hidden","url":"http://127.0.0.1/secret"},
            {"browserId":uuid::Uuid::new_v4(),"workspaceId":workspace,"title":"Fixture tab","url":"http://127.0.0.1/fixture"}
        ]}
    }});
    send(&mut sibling, result.clone()).await?;
    assert!(
        timeout(Duration::from_millis(100), owner_reply(&mut owner, "query"))
            .await
            .is_err()
    );
    send(&mut host, result.clone()).await?;
    let inventory = owner_reply(&mut owner, "query").await?;
    assert_eq!(
        inventory["message"]["payload"]["tabs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        inventory["message"]["payload"]["tabs"][0]["title"],
        "Fixture tab"
    );
    owner.send_session(snapshot("disabled")).await?;
    assert_eq!(
        owner_reply(&mut owner, "disabled").await?["message"]["payload"]["code"],
        "browser_no_host"
    );
    owner.send_session(list("release-race")).await?;
    recv(&mut host, "browser.automation.execute.request").await?;
    send(&mut host,json!({"type":"subscription.release.request","requestId":"release","subscriptionId":subscription})).await?;
    recv(&mut host, "subscription.release.response").await?;
    assert_eq!(
        owner_reply(&mut owner, "release-race").await?["message"]["payload"]["code"],
        "browser_no_host"
    );
    let mut opt_in = register.clone();
    opt_in["supportedCommands"] = json!(["list_tabs", "snapshot", "screenshot"]);
    send(&mut host, opt_in).await?;
    recv(&mut host, "browser.host.register.response").await?;
    for (id, reported_workspace) in [("other-workspace", "wrong"), ("snapshot", workspace)] {
        owner.send_session(snapshot(id)).await?;
        let request = recv(&mut host, "browser.automation.execute.request").await?;
        assert_eq!(request["message"]["command"], snapshot(id)["command"]);
        send(
            &mut host,
            json!({"type":"browser.automation.execute.response","payload":{
            "requestId":request["message"]["requestId"],"ok":true,"result":{
                "command":"snapshot","browserId":browser,"workspaceId":reported_workspace,
                "format":"aria-yaml","snapshot":"- heading: Local page","truncated":false,
                "stats":{"nodeCount":1,"refCount":0,"textLength":21}}}}),
        )
        .await?;
        let reply = owner_reply(&mut owner, id).await?;
        if reported_workspace == workspace {
            assert_eq!(
                reply["message"]["payload"]["result"]["snapshot"],
                "- heading: Local page"
            );
        } else {
            assert_eq!(reply["message"]["payload"]["code"], "browser_no_host");
        }
    }
    // A one-pixel PNG; the wire must reject inconsistent header dimensions.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jF2sAAAAASUVORK5CYII=";
    for width in [400, 1] {
        let id = format!("screenshot-{width}");
        owner
            .send_session(
                json!({"type":"browser.automation.request","requestId":id,"workspaceId":workspace,
                "command":{"command":"screenshot","args":{"browserId":browser,"fullPage":false}}}),
            )
            .await?;
        let request = recv(&mut host, "browser.automation.execute.request").await?;
        assert_eq!(request["message"]["command"]["command"], "screenshot");
        send(
            &mut host,
            json!({"type":"browser.automation.execute.response","payload":{
                "requestId":request["message"]["requestId"],"ok":true,"result":{
                    "command":"screenshot","browserId":browser,"mimeType":"image/png",
                    "dataBase64":png,"width":width,"height":1,"unrelated":"omitted"}}}),
        )
        .await?;
        let reply = owner_reply(&mut owner, &id).await?;
        if width == 1 {
            assert_eq!(
                reply["message"]["payload"]["result"],
                json!({"command":"screenshot","browserId":browser,"mimeType":"image/png",
                    "dataBase64":png,"width":1,"height":1})
            );
        } else {
            assert_eq!(reply["message"]["payload"]["code"], "browser_no_host");
        }
    }
    if let Some(path) = std::env::var_os("PILSNER_BROWSER_BROKER_CAPTURE") {
        fs::write(
            path,
            serde_json::to_vec(
                &json!({"register":register,"accepted":accepted,"execute":execute,"result":result}),
            )?,
        )?;
    }
    daemon.stop(&mut owner).await
}
