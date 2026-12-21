use futures_util::{SinkExt, StreamExt};
use pilsner_relay::{Limits, relay_with_limits};
use serde_json::json;
use std::{process::Command, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error, Message},
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn start(values: &[(&str, &str)]) -> (String, tokio::task::JoinHandle<()>) {
    let limits = Limits::from_values(|key| {
        values
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).into())
    })
    .unwrap();
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(socket, relay_with_limits(limits))
            .await
            .unwrap();
    });
    (format!("ws://{address}/ws"), task)
}

async fn recv(socket: &mut Socket) -> Message {
    tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

async fn control(socket: &mut Socket) -> serde_json::Value {
    serde_json::from_str(recv(socket).await.to_text().unwrap()).unwrap()
}

async fn close_reason(socket: &mut Socket) -> (u16, String) {
    let Message::Close(Some(close)) = recv(socket).await else {
        panic!("expected close frame")
    };
    (close.code.into(), close.reason.to_string())
}

#[test]
fn invalid_limit_exits_before_starting_without_echoing_input() {
    let out = Command::new(env!("CARGO_BIN_EXE_pilsner-relay"))
        .env_clear()
        .env("PILSNER_RELAY_MAX_CONNECTIONS", "fixture-private")
        .args(["--listen", "127.0.0.1:0"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("PILSNER_RELAY_MAX_CONNECTIONS"));
    assert!(!stderr.contains("fixture-private") && !stderr.contains("listening on"));
}

#[tokio::test]
async fn connection_limit_refuses_upgrade_and_releases_slots_on_disconnect() {
    let (url, server) = start(&[("PILSNER_RELAY_MAX_CONNECTIONS", "1")]).await;
    let address = format!("{url}?v=2&role=server&serverId=limit");
    let mut first = connect_async(&address).await.unwrap().0;
    assert_eq!(control(&mut first).await["type"], "sync");
    assert!(
        matches!(connect_async(&address).await, Err(Error::Http(reply))
        if reply.status().as_u16() == 503)
    );

    first.close(None).await.unwrap();
    let mut next = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match connect_async(&address).await {
                Ok((peer, _)) => break peer,
                Err(Error::Http(reply)) if reply.status().as_u16() == 503 => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => panic!("unexpected upgrade error: {error}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(control(&mut next).await["type"], "sync");
    server.abort();
}

#[tokio::test]
async fn waiting_frame_and_byte_limits_close_the_sender_without_poisoning_the_route() {
    for (limits, extra) in [
        (
            [
                ("PILSNER_RELAY_MAX_PENDING_FRAMES", "1"),
                ("PILSNER_RELAY_MAX_PENDING_BYTES", "64"),
            ],
            "second",
        ),
        (
            [
                ("PILSNER_RELAY_MAX_PENDING_FRAMES", "4"),
                ("PILSNER_RELAY_MAX_PENDING_BYTES", "4"),
            ],
            "23",
        ),
    ] {
        let (url, server) = start(&limits).await;
        let daemon = format!("{url}?v=2&role=server&serverId=fixture");
        let client = format!("{url}?v=2&role=client&serverId=fixture&connectionId=one");
        let mut owner = connect_async(&daemon).await.unwrap().0;
        assert_eq!(control(&mut owner).await["type"], "sync");
        let mut sender = connect_async(&client).await.unwrap().0;
        assert_eq!(control(&mut owner).await["type"], "connected");
        for data in ["ok!", extra] {
            sender.send(Message::Text(data.into())).await.unwrap();
        }
        assert_eq!(
            close_reason(&mut sender).await,
            (1013, "Relay attachment capacity".into())
        );
        assert_eq!(control(&mut owner).await["type"], "disconnected");

        let mut fresh = connect_async(&client).await.unwrap().0;
        assert_eq!(control(&mut owner).await["type"], "connected");
        fresh
            .send(Message::Binary(vec![0, 4, 255].into()))
            .await
            .unwrap();
        let mut worker = connect_async(format!("{daemon}&connectionId=one"))
            .await
            .unwrap()
            .0;
        assert_eq!(
            recv(&mut worker).await,
            Message::Binary(vec![0, 4, 255].into())
        );
        server.abort();
    }
}

#[tokio::test]
async fn expired_waiting_frames_are_removed_without_closing_another_peer() {
    let (url, server) = start(&[("PILSNER_RELAY_DATA_ATTACH_TIMEOUT_MS", "1000")]).await;
    let daemon = format!("{url}?v=2&role=server&serverId=fixture");
    let client = format!("{url}?v=2&role=client&serverId=fixture&connectionId=one");
    let mut owner = connect_async(&daemon).await.unwrap().0;
    assert_eq!(control(&mut owner).await["type"], "sync");
    let mut expiring = connect_async(&client).await.unwrap().0;
    assert_eq!(control(&mut owner).await["type"], "connected");
    let mut waiting = connect_async(&client).await.unwrap().0;
    assert_eq!(control(&mut owner).await["type"], "connected");

    expiring
        .send(Message::Text("expired".into()))
        .await
        .unwrap();
    assert_eq!(
        close_reason(&mut expiring).await,
        (1013, "Data route unavailable".into())
    );
    waiting.send(Message::Text("fresh".into())).await.unwrap();
    let mut data = connect_async(format!("{daemon}&connectionId=one"))
        .await
        .unwrap()
        .0;
    assert_eq!(recv(&mut data).await, Message::Text("fresh".into()));
    data.send(Message::Text("attached".into())).await.unwrap();
    assert_eq!(recv(&mut waiting).await, Message::Text("attached".into()));
    waiting.close(None).await.unwrap();
    assert_eq!(close_reason(&mut data).await.0, 1001);
    assert_eq!(
        control(&mut owner).await,
        json!({"type":"disconnected","connectionId":"one"})
    );
    server.abort();
}
