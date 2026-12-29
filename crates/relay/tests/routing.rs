use futures_util::{SinkExt, StreamExt};
use pilsner_relay::{Limits, relay_with_limits};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error, Message},
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Relay {
    endpoint: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Relay {
    async fn start(max_connections: &str) -> Self {
        let limits = Limits::from_values(|key| {
            (key == "PILSNER_RELAY_MAX_CONNECTIONS").then(|| max_connections.into())
        })
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}/ws", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, relay_with_limits(limits))
                .await
                .unwrap();
        });
        Self { endpoint, task }
    }

    async fn connect(&self, query: &str) -> Socket {
        self.request(query).await.unwrap()
    }

    async fn request(&self, query: &str) -> Result<Socket, Error> {
        connect_async(format!("{}?{query}", self.endpoint))
            .await
            .map(|(socket, _)| socket)
    }

    async fn rejects(&self, query: &str, status: u16) {
        match self.request(query).await {
            Err(Error::Http(response)) => assert_eq!(response.status().as_u16(), status, "{query}"),
            other => panic!("expected HTTP {status} for {query:?}, got {other:?}"),
        }
    }
}

async fn recv(socket: &mut Socket) -> Message {
    tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .expect("waiting for WebSocket frame")
        .unwrap()
        .unwrap()
}

async fn control(socket: &mut Socket) -> Value {
    serde_json::from_str(recv(socket).await.to_text().unwrap()).unwrap()
}

async fn close_code(socket: &mut Socket) -> u16 {
    let Message::Close(Some(frame)) = recv(socket).await else {
        panic!("expected a close frame");
    };
    frame.code.into()
}

async fn forward(from: &mut Socket, to: &mut Socket, frame: Message) {
    from.send(frame.clone()).await.unwrap();
    assert_eq!(recv(to).await, frame);
}

#[tokio::test]
async fn v1_defaults_to_legacy_and_ignores_connection_id() {
    let relay = Relay::start("8").await;
    let id = "literal%2Bserver%20";
    let mut old = relay.connect(&format!("role=server&serverId={id}")).await;
    let mut server = relay
        .connect(&format!(
            "v=%20%09&role=server&serverId={id}&connectionId={}",
            "unused".repeat(50)
        ))
        .await;
    assert_eq!(close_code(&mut old).await, 1008);
    let mut client = relay
        .connect(&format!("v=&role=client&serverId={id}&connectionId=other"))
        .await;
    forward(&mut client, &mut server, Message::Text("legacy".into())).await;
    forward(
        &mut server,
        &mut client,
        Message::Binary(vec![0, 255].into()),
    )
    .await;

    let mut distinct = relay.connect("role=server&serverId=literal%2Bserver").await;
    let mut distinct_client = relay
        .connect("v=%201%20&role=client&serverId=literal%2Bserver")
        .await;
    forward(
        &mut distinct_client,
        &mut distinct,
        Message::Text("different server key".into()),
    )
    .await;
    forward(
        &mut client,
        &mut server,
        Message::Text("original server key".into()),
    )
    .await;
}

#[tokio::test]
async fn route_validation_counts_utf8_bytes_before_admission() {
    let relay = Relay::start("1").await;
    let boundary = "%C3%A9".repeat(128);
    let mut accepted = relay
        .connect(&format!("v=%E2%80%832%09&role=server&serverId={boundary}"))
        .await;
    assert_eq!(
        control(&mut accepted).await,
        json!({"type":"sync","connectionIds":[]})
    );
    for query in [
        format!("v=2&role=server&serverId={boundary}x"),
        format!("v=2&role=server&serverId=fixed&connectionId={boundary}x"),
        "v=2&role=unknown&serverId=fixed".into(),
        "v=2&role=%20server&serverId=fixed".into(),
        "v=3&role=server&serverId=fixed".into(),
        "v=2&role=server&serverId=".into(),
        "v=2&role=server".into(),
        "v=2&role=server&serverId=%FF".into(),
        "v=2&role=client&serverId=fixed&connectionId=%FF".into(),
        "v=2&role=server&serverId=bad%2".into(),
        "v=2&role=client&serverId=fixed&connectionId=bad%GG".into(),
    ] {
        relay.rejects(&query, 400).await;
    }
    relay
        .rejects("v=2&role=server&serverId=%EF%BF%BD", 503)
        .await;
}

#[tokio::test]
async fn v2_trims_connection_keys_but_keeps_version_and_server_keys_separate() {
    let relay = Relay::start("10").await;
    let encoded = "%EF%BF%BD".repeat(85) + "x";
    let decoded = "\u{fffd}".repeat(85) + "x";
    let mut owner = relay
        .connect("v=2&role=server&serverId=space+&connectionId=%20")
        .await;
    let mut other = relay.connect("v=2&role=server&serverId=space").await;
    for socket in [&mut owner, &mut other] {
        assert_eq!(
            control(socket).await,
            json!({"type":"sync","connectionIds":[]})
        );
    }
    let mut legacy_server = relay.connect("v=1&role=server&serverId=space+").await;
    let mut legacy_client = relay.connect("role=client&serverId=space+").await;

    let mut client = relay
        .connect(&format!(
            "v=2&role=client&serverId=space%20&connectionId=%E2%80%83{encoded}+"
        ))
        .await;
    assert_eq!(
        control(&mut owner).await,
        json!({"type":"connected","connectionId":decoded})
    );
    let invalid = "%FF".repeat(85) + "x";
    relay
        .rejects(
            &format!("v=2&role=server&serverId=space%20&connectionId={invalid}"),
            400,
        )
        .await;
    let mut data = relay
        .connect(&format!(
            "v=2&role=server&serverId=space+&connectionId={encoded}"
        ))
        .await;
    forward(
        &mut client,
        &mut data,
        Message::Binary(vec![1, 0, 255].into()),
    )
    .await;
    forward(
        &mut legacy_client,
        &mut legacy_server,
        Message::Text("still v1".into()),
    )
    .await;
    let mut rejoined = relay.connect("v=2&role=server&serverId=space").await;
    assert_eq!(close_code(&mut other).await, 1008);
    assert_eq!(
        control(&mut rejoined).await,
        json!({"type":"sync","connectionIds":[]})
    );
}

#[tokio::test]
async fn v2_generated_routes_route_and_teardown_only_current_peers() {
    let relay = Relay::start("12").await;
    let mut owner = relay.connect("v=2&role=server&serverId=sim").await;
    assert_eq!(
        control(&mut owner).await,
        json!({"type":"sync","connectionIds":[]})
    );
    let mut first = relay.connect("v=2&role=client&serverId=sim").await;
    let first_id = control(&mut owner).await["connectionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut second = relay
        .connect("v=2&role=client&serverId=sim&connectionId=%09")
        .await;
    let second_id = control(&mut owner).await["connectionId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(first_id.starts_with("conn_") && second_id.starts_with("conn_"));
    assert_ne!(first_id, second_id);
    let first_data = format!("v=2&role=server&serverId=sim&connectionId={first_id}");
    let mut old_data = relay.connect(&first_data).await;
    forward(
        &mut first,
        &mut old_data,
        Message::Text("before replacement".into()),
    )
    .await;
    let mut data = relay.connect(&first_data).await;
    assert_eq!(close_code(&mut old_data).await, 1008);
    let response = Message::Binary(vec![1, 2, 3].into());
    forward(&mut data, &mut first, response).await;
    let mut second_data = relay
        .connect(&format!(
            "v=2&role=server&serverId=sim&connectionId={second_id}"
        ))
        .await;
    forward(
        &mut second,
        &mut second_data,
        Message::Text("other generated route".into()),
    )
    .await;

    let mut sibling = relay
        .connect(&format!(
            "v=2&role=client&serverId=sim&connectionId={first_id}"
        ))
        .await;
    assert_eq!(
        control(&mut owner).await,
        json!({"type":"connected","connectionId":first_id})
    );
    data.send(Message::Text("fan out".into())).await.unwrap();
    for client in [&mut first, &mut sibling] {
        assert_eq!(recv(client).await, Message::Text("fan out".into()));
    }
    first.close(None).await.unwrap();
    forward(
        &mut sibling,
        &mut data,
        Message::Text("remaining client".into()),
    )
    .await;
    sibling.close(None).await.unwrap();
    assert_eq!(close_code(&mut data).await, 1001);
    assert_eq!(
        control(&mut owner).await,
        json!({"type":"disconnected","connectionId":first_id})
    );
    second_data.close(None).await.unwrap();
    assert_eq!(close_code(&mut second).await, 1012);
    assert_eq!(
        control(&mut owner).await,
        json!({"type":"disconnected","connectionId":second_id})
    );
}

#[tokio::test]
async fn data_disconnect_delivers_queued_frames_before_client_close() {
    let relay = Relay::start("4").await;
    let mut control_socket = relay.connect("v=2&role=server&serverId=ordered").await;
    assert_eq!(control(&mut control_socket).await["type"], "sync");
    let mut client = relay
        .connect("v=2&role=client&serverId=ordered&connectionId=reader")
        .await;
    assert_eq!(control(&mut control_socket).await["type"], "connected");
    let mut data = relay
        .connect("v=2&role=server&serverId=ordered&connectionId=reader")
        .await;
    forward(&mut client, &mut data, Message::Text("reader ready".into())).await;

    // Hit the close and data branches together. An authenticated revocation
    // notice is opaque to the relay and can be the last queued data frame.
    let last = Message::Binary(vec![0x42, 0x00, 0xff].into());
    data.feed(last.clone()).await.unwrap();
    data.send(Message::Close(None)).await.unwrap();

    assert_eq!(recv(&mut client).await, last);
    assert_eq!(close_code(&mut client).await, 1012);
    assert_eq!(control(&mut control_socket).await["type"], "disconnected");
}
