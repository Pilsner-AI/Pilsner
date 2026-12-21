use futures_util::{SinkExt, StreamExt};
use pilsner_client::{Auth, Client, ConnectionError, Incoming};
use pilsner_frame_transport::{Decoder, Frame, Framing};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::oneshot,
    time::{Duration, timeout},
};
use tokio_tungstenite::{
    accept_async, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};

fn info(version: u64, release: &str) -> Message {
    server_info(version, release, json!({"providersSnapshot":true}))
}

fn server_info(version: u64, release: &str, features: Value) -> Message {
    Message::Text(json!({"type":"session","message":{"type":"status","payload":{
        "status":"server_info","protocolVersion":version,"serverId":"fixture","hostname":"Fixture","version":release,
        "features":features
    }}}).to_string().into())
}

async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    (listener, url)
}

#[tokio::test]
async fn direct_frames_preserve_binary_order_and_legacy_json_reads() {
    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let _hello = ws.next().await.unwrap().unwrap();
        ws.send(info(1, "0.21.3")).await.unwrap();
        assert_eq!(
            ws.next().await.unwrap().unwrap(),
            Message::Binary(vec![2, 9, 0, 255].into())
        );
        ws.send(Message::Binary(vec![0x31, 1, 1, 3, 9, 0, 255].into()))
            .await
            .unwrap();
        ws.send(Message::Ping(vec![7].into())).await.unwrap();
        ws.send(Message::Text(json!({"revision": 2}).to_string().into()))
            .await
            .unwrap();
        ws.send(Message::Binary(vec![1, 3, 0, 1].into()))
            .await
            .unwrap();
        ws.send(Message::Binary(vec![1, 4, 2, 3].into()))
            .await
            .unwrap();
        ws.send(Message::Text(json!({"revision": 3}).to_string().into()))
            .await
            .unwrap();
        ws.close(None).await.unwrap();
    });
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    client.send_binary(vec![2, 9, 0, 255]).await.unwrap();
    assert_eq!(
        client.recv_frame().await.unwrap(),
        Incoming::Binary(vec![0x31, 1, 1, 3, 9, 0, 255].into())
    );
    assert_eq!(
        client.recv_frame().await.unwrap(),
        Incoming::Json(json!({"revision": 2}))
    );
    assert_eq!(
        client.recv_frame().await.unwrap(),
        Incoming::Binary(vec![1, 3, 0, 1].into())
    );
    assert_eq!(client.recv().await.unwrap(), json!({"revision": 3}));
    assert!(client.recv_frame().await.is_err());
    server.await.unwrap();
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
            assert_eq!(hello["capabilities"]["binary_chunking_v1"], true);
            assert_eq!(hello["capabilities"]["owned_subscriptions"], true);
            assert_eq!(hello["capabilities"]["explicit_event_subscriptions"], true);
            assert_eq!(hello["capabilities"]["all_providers"], true);
            assert_eq!(hello["capabilities"]["custom_mode_icons"], true);
            assert_eq!(hello["capabilities"]["reasoning_merge_enum"], true);
            assert_eq!(
                hello["capabilities"]["frame_codecs"],
                json!(["deflate-raw"])
            );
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

#[tokio::test]
async fn negotiated_frames_resume_after_cancelled_read_and_preserve_wire_order() {
    let (listener, url) = listener().await;
    let (received_ping, ping_seen) = oneshot::channel();
    let (continue_server, send_end) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let hello = read_frame(&mut ws).await;
        assert_eq!(hello["type"], "hello");
        ws.send(server_info(
            1,
            "0.21.3",
            json!({"binaryChunkingV1":true,"frameCodecs":["unknown","deflate-raw"]}),
        ))
        .await
        .unwrap();
        let mut first = vec![0x31, 1, 0, 1];
        first.extend_from_slice(b"{\"part");
        ws.send(Message::Binary(first.into())).await.unwrap();
        ws.send(Message::Ping(vec![77].into())).await.unwrap();
        assert_eq!(
            ws.next().await.unwrap().unwrap(),
            Message::Pong(vec![77].into())
        );
        received_ping.send(()).unwrap();
        send_end.await.unwrap();
        let mut last = vec![0x31, 1, 0, 2];
        last.extend_from_slice(b"s\":2}");
        ws.send(Message::Binary(last.into())).await.unwrap();
        // Raw DEFLATE of {"compressed":true}, generated independently with zlib.
        ws.send(Message::Binary(
            vec![
                0x31, 1, 0, 7, 171, 86, 74, 206, 207, 45, 40, 74, 45, 46, 78, 77, 81, 178, 42, 41,
                42, 77, 173, 5, 0,
            ]
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Binary(vec![4, 0, 255].into()))
            .await
            .unwrap();
        let Message::Binary(bytes) = ws.next().await.unwrap().unwrap() else {
            panic!("expected encoded binary message");
        };
        assert_eq!(&bytes[..4], &[0x31, 1, 1, 7]);
        let mut decoder = Decoder::new(Framing {
            chunking: true,
            deflate: true,
        });
        decoder.push(Frame::Binary(bytes)).unwrap();
        assert!(
            matches!(decoder.take().await.unwrap(), Some(Frame::Binary(body)) if body.as_ref() == vec![42; 8192])
        );
    });
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = client.recv_frame() => panic!("incomplete frame was delivered: {result:?}"),
            result = ping_seen => result.unwrap(),
        }
        continue_server.send(()).unwrap();
        assert_eq!(client.recv().await.unwrap(), json!({"parts":2}));
        assert_eq!(client.recv().await.unwrap(), json!({"compressed":true}));
        assert_eq!(
            client.recv_frame().await.unwrap(),
            Incoming::Binary(vec![4, 0, 255].into())
        );
        client.send_binary(vec![42; 8192]).await.unwrap();
        server.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancelling_admitted_write_requires_a_new_socket() {
    let (listener, url) = listener().await;
    let (first_chunk, first_seen) = oneshot::channel();
    let (release_server, released) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let _ = read_frame(&mut ws).await;
        ws.send(server_info(1, "0.20.1", json!({"binaryChunkingV1":true})))
            .await
            .unwrap();
        let Message::Binary(bytes) = ws.next().await.unwrap().unwrap() else {
            panic!("expected first chunk");
        };
        assert_eq!(&bytes[..4], &[0x31, 1, 1, 1]);
        first_chunk.send(()).unwrap();
        released.await.unwrap();
    });
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = client.send_binary(vec![42; 32 * 1024 * 1024]) => panic!("write completed unexpectedly: {result:?}"),
            result = first_seen => result.unwrap(),
        }
        let error = client.send_binary(vec![2, 3]).await.unwrap_err();
        assert!(error.to_string().contains("reconnect"), "{error:#}");
        assert!(client.recv_frame().await.is_err());
        release_server.send(()).unwrap();
        server.await.unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn close_reports_an_incomplete_logical_message() {
    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let _ = read_frame(&mut ws).await;
        ws.send(server_info(1, "0.21.3", json!({"binaryChunkingV1":true})))
            .await
            .unwrap();
        ws.send(Message::Binary(vec![0x31, 1, 1, 1, 42].into()))
            .await
            .unwrap();
        ws.close(None).await.unwrap();
    });
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    let error = client.recv_frame().await.unwrap_err();
    assert!(error.to_string().contains("truncated chunked message"));
    server.await.unwrap();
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

type FixtureSocket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

async fn read_frame(ws: &mut FixtureSocket) -> Value {
    serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap()
}

async fn send_frame(ws: &mut FixtureSocket, kind: &str, payload: Value) {
    ws.send(Message::Text(
        json!({"type":"session","message":{"type":kind,"payload":payload}})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
}

#[tokio::test]
async fn native_finish_wait_correlates_responses_and_preserves_explicit_reply_fields() {
    use pilsner_client::FinishStatus;
    use std::time::Duration;

    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let _ = read_frame(&mut ws).await;
        ws.send(info(1, "0.21.3")).await.unwrap();
        for (status, timeout, error, last_message) in [
            ("idle", Some(120_000), None, Some("fixture output")),
            ("permission", None, None, None),
            ("timeout", Some(1), None, None),
            ("error", Some(2_147_483_647), Some("fixture failure"), None),
        ] {
            let frame = read_frame(&mut ws).await;
            assert_eq!(frame["type"], "session");
            let req = &frame["message"];
            assert_eq!(req["type"], "wait_for_finish_request");
            assert_eq!(req["agentId"], "Exact title");
            assert_eq!(req.get("timeoutMs").and_then(Value::as_u64), timeout);
            assert_eq!(req.get("timeoutMs").is_some(), timeout.is_some());
            assert!(req.get("pilsnerRecord").is_none());
            let id = req["requestId"].as_str().unwrap();
            assert!(uuid::Uuid::parse_str(id).is_ok());
            send_frame(&mut ws, "agent_update", json!({"requestId":id})).await;
            send_frame(
                &mut ws,
                "rpc_error",
                json!({"requestId":"unrelated","error":"ignore this"}),
            )
            .await;
            send_frame(
                &mut ws,
                "wait_for_finish_response",
                json!({"requestId":"unrelated"}),
            )
            .await;
            if status == "timeout" {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            let final_agent = if error.is_none() {
                json!({"id":"agent"})
            } else {
                Value::Null
            };
            send_frame(
                &mut ws,
                "wait_for_finish_response",
                json!({"requestId":id,"status":status,"final":final_agent,"error":error,"lastMessage":last_message}),
            )
            .await;
        }
    });
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    for invalid in [
        Duration::ZERO,
        Duration::from_micros(500),
        Duration::from_millis(2_147_483_648),
        Duration::MAX,
    ] {
        assert!(
            client
                .wait_for_finish("Exact title", Some(invalid))
                .await
                .is_err()
        );
    }
    for (status, timeout, error, last_message) in [
        (
            FinishStatus::Idle,
            Some(120_000),
            None,
            Some("fixture output"),
        ),
        (FinishStatus::Permission, None, None, None),
        (FinishStatus::Timeout, Some(1), None, None),
        (
            FinishStatus::Error,
            Some(2_147_483_647),
            Some("fixture failure"),
            None,
        ),
    ] {
        let reply = client
            .wait_for_finish("Exact title", timeout.map(Duration::from_millis))
            .await
            .unwrap();
        assert_eq!(reply.status, status);
        assert_eq!(
            reply.final_agent,
            error.is_none().then(|| json!({"id":"agent"}))
        );
        assert_eq!(reply.error.as_deref(), error);
        assert_eq!(reply.last_message.as_deref(), last_message);
    }
    server.await.unwrap();
}

#[tokio::test]
async fn native_finish_wait_rejects_correlated_protocol_errors_and_malformed_payloads() {
    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let _ = read_frame(&mut ws).await;
        send_frame(
            &mut ws,
            "status",
            json!({"status":"server_info","protocolVersion":1,"serverId":"fixture","hostname":"Fixture",
                "version":"0.1.0","features":{"pilsnerFinishRecord":true}}),
        )
        .await;
        for (kind, mut payload) in [
            ("error", json!({"message":"fixture private detail"})),
            ("rpc_error", json!({"error":"fixture private detail"})),
            (
                "wait_for_finish_response",
                json!({"status":"fixture private status","final":null,"error":null,"lastMessage":null}),
            ),
            (
                "wait_for_finish_response",
                json!({"status":"idle","error":null,"lastMessage":null}),
            ),
            (
                "wait_for_finish_response",
                json!({"status":"idle","final":null,"lastMessage":null}),
            ),
            (
                "wait_for_finish_response",
                json!({"status":"idle","final":null,"error":null}),
            ),
            (
                "wait_for_finish_response",
                json!({"status":"idle","final":null,"error":null,"lastMessage":{"fixture":true}}),
            ),
        ] {
            let frame = read_frame(&mut ws).await;
            assert_eq!(frame["message"]["pilsnerRecord"], true);
            payload["requestId"] = frame["message"]["requestId"].clone();
            send_frame(&mut ws, kind, payload).await;
        }
    });
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    for diagnostic in [
        "host rejected finish wait request",
        "host rejected finish wait request",
        "invalid finish wait response status",
        "invalid finish wait response final agent",
        "invalid finish wait response field error",
        "invalid finish wait response field lastMessage",
        "invalid finish wait response field lastMessage",
    ] {
        let error = client.wait_for_finish("agent", None).await.unwrap_err();
        assert_eq!(format!("{error:?}"), diagnostic);
    }
    server.await.unwrap();
}

#[tokio::test]
async fn ssh_stdio_forwards_native_finish_wait_and_generic_operations() {
    use pilsner_client::serve_ssh_stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex, split};

    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(socket).await.unwrap();
        let _ = read_frame(&mut ws).await;
        ws.send(info(1, "0.21.3")).await.unwrap();
        let wait = read_frame(&mut ws).await;
        assert_eq!(wait["message"]["type"], "wait_for_finish_request");
        assert_eq!(wait["message"]["pilsnerRecord"], true);
        assert_eq!(wait["message"]["timeoutMs"], 120_000);
        send_frame(
            &mut ws,
            "wait_for_finish_response",
            json!({"requestId":wait["message"]["requestId"],"status":"idle","final":null,"error":null,"lastMessage":null}),
        )
        .await;
        let op = read_frame(&mut ws).await;
        assert_eq!(op["message"]["type"], "pilsner.request");
        send_frame(
            &mut ws,
            "pilsner.response",
            json!({"requestId":op["message"]["requestId"],"result":{"ok":true}}),
        )
        .await;
        assert!(matches!(
            ws.next().await.unwrap().unwrap(),
            Message::Close(_)
        ));
    });
    let client = Client::connect(&url, Auth::None).await.unwrap();
    let (mut io, relay) = duplex(4096);
    let (relay_input, relay_output) = split(relay);
    let relay = tokio::spawn(serve_ssh_stdio(client, relay_input, relay_output));

    let size = io.read_u32().await.unwrap();
    let mut body = vec![0; size as usize];
    io.read_exact(&mut body).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["type"],
        "pilsner.ssh.ready"
    );

    for (request, response_type) in [
        (
            json!({"type":"wait_for_finish_request","requestId":"wait","agentId":"agent","timeoutMs":120_000,"pilsnerRecord":true}),
            "wait_for_finish_response",
        ),
        (
            json!({"type":"pilsner.request","requestId":"op","action":"agent.list","args":{},"idempotencyKey":"fixture"}),
            "pilsner.response",
        ),
    ] {
        let frame = serde_json::to_vec(&json!({"type":"session","message":request})).unwrap();
        io.write_u32(frame.len() as u32).await.unwrap();
        io.write_all(&frame).await.unwrap();
        let size = io.read_u32().await.unwrap();
        body.resize(size as usize, 0);
        io.read_exact(&mut body).await.unwrap();
        let response: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(response["message"]["type"], response_type);
        assert_eq!(
            response["message"]["payload"]["requestId"],
            request["requestId"]
        );
    }
    io.shutdown().await.unwrap();
    relay.await.unwrap().unwrap();
    server.await.unwrap();
}

fn agent_row(seq: i64, kind: &str) -> Value {
    json!({"agentId":"fixture-agent","seq":seq,"kind":kind,"data":{"text":format!("row {seq}")},"at":"fixture"})
}

async fn expect_operation(ws: &mut FixtureSocket, action: &str, args: Value) -> Value {
    let frame = read_frame(ws).await;
    assert_eq!(frame["type"], "session");
    let request = &frame["message"];
    assert_eq!(request["type"], "pilsner.request");
    assert_eq!(request["action"], action);
    assert_eq!(request["args"], args);
    request["requestId"].clone()
}

async fn operation_result(ws: &mut FixtureSocket, request_id: Value, result: Value) {
    send_frame(
        ws,
        "pilsner.response",
        json!({"requestId":request_id,"result":result}),
    )
    .await;
}

async fn stream_connection(listener: &TcpListener) -> FixtureSocket {
    let (socket, _) = listener.accept().await.unwrap();
    let mut ws = accept_async(socket).await.unwrap();
    let _ = read_frame(&mut ws).await;
    ws.send(info(1, "0.1.0")).await.unwrap();
    let watch = expect_operation(&mut ws, "watch", json!({"id":"fixture-agent"})).await;
    operation_result(&mut ws, watch, json!({"subscribed":true})).await;
    ws
}

async fn stream_status(ws: &mut FixtureSocket, status: &str) {
    let id = expect_operation(ws, "agent.get", json!({"id":"fixture-agent"})).await;
    operation_result(ws, id, json!({"id":"fixture-agent","status":status})).await;
}

async fn logs_request(ws: &mut FixtureSocket, after: i64) -> Value {
    expect_operation(
        ws,
        "agent.logs",
        json!({"id":"fixture-agent","after":after,"limit":250}),
    )
    .await
}

#[tokio::test]
async fn agent_stream_catches_up_live_gaps_and_disconnect_without_duplicate_rows() {
    use pilsner_client::AgentStreamDisconnected;
    use tokio::time::{Duration, timeout};

    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let mut ws = stream_connection(&listener).await;
        stream_status(&mut ws, "running").await;
        let request = logs_request(&mut ws, 0).await;
        send_frame(&mut ws, "pilsner.event", agent_row(2, "text_delta")).await;
        operation_result(
            &mut ws,
            request,
            json!([agent_row(1, "user_message"), agent_row(2, "text_delta")]),
        )
        .await;

        send_frame(&mut ws, "pilsner.event", agent_row(2, "text_delta")).await;
        send_frame(&mut ws, "pilsner.event", agent_row(3, "text_delta")).await;
        send_frame(&mut ws, "pilsner.event", agent_row(5, "text_delta")).await;
        stream_status(&mut ws, "running").await;
        let request = logs_request(&mut ws, 3).await;
        operation_result(
            &mut ws,
            request,
            json!([agent_row(4, "text_delta"), agent_row(5, "text_delta")]),
        )
        .await;
        ws.close(None).await.unwrap();

        let mut ws = stream_connection(&listener).await;
        stream_status(&mut ws, "running").await;
        let request = logs_request(&mut ws, 5).await;
        send_frame(&mut ws, "pilsner.event", agent_row(7, "completed")).await;
        operation_result(&mut ws, request, json!([agent_row(6, "text_delta")])).await;

        stream_status(&mut ws, "idle").await;
        let request = logs_request(&mut ws, 6).await;
        operation_result(&mut ws, request, json!([agent_row(7, "completed")])).await;
    });

    let mut cursor = 0;
    let mut observed = Vec::new();
    let mut emit = |row: &Value| {
        observed.push(row["seq"].as_i64().unwrap());
        Ok(())
    };
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    let error = timeout(
        Duration::from_secs(5),
        client.stream_agent("fixture-agent", &mut cursor, &mut emit),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(error.is::<AgentStreamDisconnected>());
    assert_eq!(cursor, 5);

    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    let state = timeout(
        Duration::from_secs(5),
        client.stream_agent("fixture-agent", &mut cursor, &mut emit),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(state["status"], "idle");
    assert_eq!(cursor, 7);
    assert_eq!(observed, [1, 2, 3, 4, 5, 6, 7]);
    server.await.unwrap();
}

#[tokio::test]
async fn unsequenced_queue_hint_wakes_idle_stream_without_becoming_output() {
    let (listener, url) = listener().await;
    let server = tokio::spawn(async move {
        let mut ws = stream_connection(&listener).await;
        stream_status(&mut ws, "initializing").await;
        let request = logs_request(&mut ws, 0).await;
        operation_result(&mut ws, request, json!([])).await;
        send_frame(
            &mut ws,
            "pilsner.event",
            json!({"agentId":"fixture-agent","kind":"queue_changed"}),
        )
        .await;
        stream_status(&mut ws, "idle").await;
        let request = logs_request(&mut ws, 0).await;
        operation_result(&mut ws, request, json!([])).await;
    });

    let mut cursor = 0;
    let mut client = Client::connect(&url, Auth::None).await.unwrap();
    let state = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.stream_agent("fixture-agent", &mut cursor, |_| {
            panic!("hint is not durable output")
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(state["status"], "idle");
    assert_eq!(cursor, 0);
    server.await.unwrap();
}
