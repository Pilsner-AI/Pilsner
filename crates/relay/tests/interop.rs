use futures_util::{SinkExt, StreamExt};
use pilsner_relay::protected::{self, Frame, Kind, WireFrame};
use serde_json::Value;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn relay() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let run = tokio::spawn(async move {
        axum::serve(listener, pilsner_relay::relay()).await.unwrap();
    });
    (format!("ws://{address}/ws"), run)
}

async fn connect(url: String) -> Ws {
    connect_async(url).await.unwrap().0
}

async fn recv(socket: &mut Ws) -> Message {
    tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

async fn text(socket: &mut Ws) -> Value {
    serde_json::from_str(recv(socket).await.to_text().unwrap()).unwrap()
}

fn wire(frame: WireFrame) -> Message {
    match frame {
        WireFrame::Text(t) => Message::Text(t.into()),
        WireFrame::Binary(b) => Message::Binary(b.into()),
    }
}

fn unwrap_wire(frame: Message) -> WireFrame {
    match frame {
        Message::Text(t) => WireFrame::Text(t.to_string()),
        Message::Binary(b) => WireFrame::Binary(b.to_vec()),
        _ => panic!("unexpected WebSocket frame"),
    }
}

#[tokio::test]
async fn v2_pairs_clients_with_upstream_route_shape_and_passes_protected_records() {
    let (endpoint, server) = relay().await;
    for binary in [true, false] {
        let identity = protected::generate_identity().unwrap();
        let (initiator, hello) = protected::Initiator::start(&identity.public, binary).unwrap();
        let mut app = connect(format!(
            "{endpoint}?v=2&role=client&serverId=srv&connectionId=c"
        ))
        .await;
        app.send(Message::Text(hello.clone().into())).await.unwrap();

        let mut control = connect(format!("{endpoint}?v=2&role=server&serverId=srv")).await;
        assert_eq!(
            text(&mut control).await["connectionIds"],
            serde_json::json!(["c"])
        );
        let mut daemon = connect(format!(
            "{endpoint}?v=2&role=server&serverId=srv&connectionId=c"
        ))
        .await;
        let seen = recv(&mut daemon).await;
        assert_eq!(seen.to_text().unwrap(), hello);
        let (mut responder, ready) =
            protected::accept(&identity.private, seen.to_text().unwrap()).unwrap();
        daemon
            .send(Message::Text(ready.clone().into()))
            .await
            .unwrap();
        let incoming_ready = recv(&mut app).await;
        let mut client = initiator.finish(incoming_ready.to_text().unwrap()).unwrap();

        let frame = Frame {
            kind: Kind::Binary,
            bytes: (0..140_000).map(|n| (n % 251) as u8).collect(),
        };
        app.send(wire(client.encode(&frame).unwrap()))
            .await
            .unwrap();
        let ciphertext = recv(&mut daemon).await;
        assert_eq!(
            responder.decode(unwrap_wire(ciphertext.clone())).unwrap(),
            frame
        );
        assert!(responder.decode(unwrap_wire(ciphertext)).is_err());

        let new_client = connect(format!(
            "{endpoint}?v=2&role=client&serverId=srv&connectionId=other"
        ))
        .await;
        assert_eq!(text(&mut control).await["connectionId"], "other");
        daemon.close(None).await.unwrap();
        let Message::Close(Some(close)) = recv(&mut app).await else {
            panic!("missing close")
        };
        assert_eq!(u16::from(close.code), 1012);
        drop(control);
        drop(new_client);
    }
    server.abort();
}

#[tokio::test]
async fn v1_replaces_only_its_role_and_keeps_binary_opaque() {
    let (endpoint, server) = relay().await;
    let mut old = connect(format!("{endpoint}?role=server&serverId=srv")).await;
    let mut client = connect(format!("{endpoint}?role=client&serverId=srv")).await;
    let mut daemon = connect(format!("{endpoint}?v=1&role=server&serverId=srv")).await;
    let Message::Close(Some(close)) = recv(&mut old).await else {
        panic!("expected replacement close")
    };
    assert_eq!(u16::from(close.code), 1008);
    client
        .send(Message::Binary(vec![0, 1, 0, 255].into()))
        .await
        .unwrap();
    assert_eq!(recv(&mut daemon).await.into_data().as_ref(), [0, 1, 0, 255]);
    server.abort();
}

fn hex(s: &str) -> Vec<u8> {
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn accepts_original_paseo_noise_vectors_when_supplied() {
    // The original vectors remain in their upstream checkout instead of
    // relicensing someone else's fixture in this package.
    let Some(file) = std::env::var_os("PILSNER_PASEO_NOISE_FIXTURES") else {
        return;
    };
    let json: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let vectors = json["vectors"].as_array().unwrap();
    assert!(!vectors.is_empty());
    for vector in vectors {
        let field = |key: &str| hex(vector[key].as_str().unwrap());
        let prologue = field("init_prologue");
        let public = field("init_remote_static");
        let private = field("resp_static");
        let initiator_key = field("init_ephemeral");
        let responder_key = field("resp_ephemeral");
        let mut client = snow::Builder::new("Noise_NK_25519_ChaChaPoly_SHA256".parse().unwrap())
            .prologue(&prologue)
            .unwrap()
            .remote_public_key(&public)
            .unwrap()
            .fixed_ephemeral_key_for_testing_only(&initiator_key)
            .build_initiator()
            .unwrap();
        let mut daemon = snow::Builder::new("Noise_NK_25519_ChaChaPoly_SHA256".parse().unwrap())
            .prologue(&prologue)
            .unwrap()
            .local_private_key(&private)
            .unwrap()
            .fixed_ephemeral_key_for_testing_only(&responder_key)
            .build_responder()
            .unwrap();
        let list = vector["messages"].as_array().unwrap();
        let mut out = [0; 4096];
        for (n, message) in list[..2].iter().enumerate() {
            let plain = hex(message["payload"].as_str().unwrap());
            let ciphertext = hex(message["ciphertext"].as_str().unwrap());
            let (sender, receiver) = if n == 0 {
                (&mut client, &mut daemon)
            } else {
                (&mut daemon, &mut client)
            };
            let size = sender.write_message(&plain, &mut out).unwrap();
            assert_eq!(&out[..size], ciphertext);
            let size = receiver.read_message(&ciphertext, &mut out).unwrap();
            assert_eq!(&out[..size], plain);
        }
        if let Some(expected) = vector["handshake_hash"].as_str() {
            assert_eq!(client.get_handshake_hash(), hex(expected));
        }
        let mut client = client.into_transport_mode().unwrap();
        let mut daemon = daemon.into_transport_mode().unwrap();
        for (n, message) in list[2..].iter().enumerate() {
            let plain = hex(message["payload"].as_str().unwrap());
            let ciphertext = hex(message["ciphertext"].as_str().unwrap());
            let (sender, receiver) = if n % 2 == 0 {
                (&mut client, &mut daemon)
            } else {
                (&mut daemon, &mut client)
            };
            let size = sender.write_message(&plain, &mut out).unwrap();
            assert_eq!(&out[..size], ciphertext);
            let size = receiver.read_message(&ciphertext, &mut out).unwrap();
            assert_eq!(&out[..size], plain);
        }
    }
}
