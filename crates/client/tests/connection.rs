use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client, ConnectionError};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::{
    accept_async, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};

fn info(version: u64, release: &str) -> Message {
    Message::Text(json!({"type":"session","message":{"type":"status","payload":{
        "status":"server_info","protocolVersion":version,"serverId":"fixture","hostname":"Fixture","version":release,
        "features":{"providersSnapshot":true}
    }}}).to_string().into())
}

async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    (listener, url)
}

#[tokio::test]
async fn pinned_hello_negotiates_both_paseo_releases_and_pilsner() {
    for (version, bearer) in [("0.20.1", false), ("0.21.3", false), ("0.1.0", true)] {
        let (listener, url) = listener().await;
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(socket, |req: &Request, response: Response| {
                assert_eq!(
                    req.headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok()),
                    bearer.then_some("Bearer fixture-safe")
                );
                assert!(!req.headers().contains_key("sec-websocket-protocol"));
                Ok(response)
            })
            .await
            .unwrap();
            let hello: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(hello["clientType"], "cli");
            assert_eq!(hello["protocolVersion"], 1);
            assert_eq!(hello["capabilities"]["hello_rejection"], true);
            assert_eq!(hello["capabilities"]["evolvable_hello_rejection"], true);
            assert!(hello["capabilities"].get("frame_codecs").is_none());
            assert!(hello["clientInfo"]["platform"].is_string());
            if bearer {
                assert_eq!(hello["auth"]["password"], "fixture-safe");
            } else {
                assert!(hello.get("auth").is_none());
            }
            ws.send(Message::Ping(vec![1].into())).await.unwrap();
            assert!(matches!(
                ws.next().await.unwrap().unwrap(),
                Message::Pong(_)
            ));
            ws.send(info(1, version)).await.unwrap();
            let message: Value =
                serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
            assert_eq!(
                message,
                json!({"type":"session","message":{"type":"fetch_workspaces_request","requestId":"fixture"}})
            );
        });
        let auth = if bearer {
            Auth::Password("fixture-safe".into())
        } else {
            Auth::None
        };
        let mut client = Client::connect(&url, auth).await.unwrap();
        assert_eq!(client.info["version"], version);
        client
            .send_session(json!({"type":"fetch_workspaces_request","requestId":"fixture"}))
            .await
            .unwrap();
        server.await.unwrap();
    }
}

async fn reject(frame: Message, auth: Auth) -> anyhow::Error {
    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let _ = ws.next().await.unwrap().unwrap();
        ws.send(frame).await.unwrap();
    });
    let error = Client::connect(&url, auth)
        .await
        .err()
        .expect("handshake rejection");
    server.await.unwrap();
    error
}

#[tokio::test]
async fn structured_and_legacy_rejection_are_actionable_and_redact_credentials() {
    let error = reject(
        Message::Text(
            json!({"type":"hello.rejected","reason":"new_auth_method",
        "accepts":["password","device"],"message":"Use device approval. fixture-secret\n"})
            .to_string()
            .into(),
        ),
        Auth::Local("fixture-secret".into()),
    )
    .await;
    assert_eq!(
        error.downcast_ref::<ConnectionError>(),
        Some(&ConnectionError::Rejected {
            reason: "new_auth_method".into(),
            accepts: vec!["password".into(), "device".into()],
            message: Some("Use device approval. [redacted]".into()),
        })
    );
    assert!(!format!("{error:?}").contains("fixture-secret"));
    let error = reject(
        Message::Close(Some(CloseFrame {
            code: CloseCode::Library(4401),
            reason: "Password required".into(),
        })),
        Auth::None,
    )
    .await;
    assert!(error.to_string().contains("requires a password"));
    let error = reject(
        Message::Close(Some(CloseFrame {
            code: CloseCode::Library(4003),
            reason: "Incompatible protocol version".into(),
        })),
        Auth::None,
    )
    .await;
    assert!(error.to_string().contains("protocol version 1"));
    let error = reject(info(2, "0.21.3"), Auth::None).await;
    assert_eq!(
        error.downcast_ref::<ConnectionError>(),
        Some(&ConnectionError::UnsupportedVersion { server: 2 })
    );
}

#[tokio::test]
async fn accepts_an_upstream_sized_single_frame() {
    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let _ = ws.next().await.unwrap().unwrap();
        ws.send(info(1, "0.21.3")).await.unwrap();
        let payload = "x".repeat(17 * 1024 * 1024);
        ws.send(Message::Text(format!("{{\"data\":\"{payload}\"}}").into()))
            .await
            .unwrap();
    });
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    assert_eq!(
        client.recv().await.unwrap()["data"].as_str().unwrap().len(),
        17 * 1024 * 1024
    );
    server.await.unwrap();
}
