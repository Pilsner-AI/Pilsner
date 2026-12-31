use super::*;
use crate::{
    http::router_with_integrations,
    store::{Report, Store},
};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use tower::ServiceExt;

const BOOT: &str = "synthetic-messenger-bootstrap-key";
const SECRET: &str = "synthetic-messenger-authentication";
const VERIFY: &str = "synthetic-callback-verification";
const PHONE: &str = "10000000000000001";
const SIGNAL: &str = "aa22a245-041b-4d1a-b097-8297652cd751";
const SENDER: &str = "11111111-1111-4111-8111-111111111111";
const ORG: &str = "messenger";
const HEADER: &str = "x-telegram-bot-api-secret-token";

fn app(store: &Store) -> Router {
    let endpoint = |name: &str, account: &str| {
        Some(Endpoint {
            org: ORG.into(),
            connection: name.into(),
            key: Credentials {
                account: account.into(),
                secret: SECRET.as_bytes().to_vec(),
                verify_token: Some(VERIFY.as_bytes().to_vec()),
            },
        })
    };
    router_with_integrations(
        AppState {
            store: store.clone(),
            integration: None,
        },
        NativeIngress {
            messenger: Config {
                telegram: endpoint("telegram", "7777"),
                whatsapp: endpoint("whatsapp", PHONE),
                signal: endpoint("signal", SIGNAL),
            },
            ..Default::default()
        },
    )
}

fn draft() -> String {
    json!({"name":"commands","on":{
        "telegram.message":{"connection":"telegram","filters":{"from_users":["12345","12346"]}},
        "whatsapp.message":{"connection":"whatsapp","filters":{"from_users":["15550100100"]}},
        "signal.message":{"connection":"signal","filters":{"from_users":[SENDER]}}
    },"run":{"target":{"workspace":"fixture"},"agent":{"provider":"fixture"},"prompt":"Review ${{ pilsner.prompt }}"}}).to_string()
}

fn setup(store: &Store) {
    store.create_org(ORG, "Synthetic direct messages").unwrap();
    store
        .save_trigger(ORG, "commands", &draft(), Some(0))
        .unwrap();
}

fn telegram_msg(sender: u64, id: u64) -> Value {
    json!({"update_id":id,"message":{"date":now_ms()/1000,"message_id":id,
        "from":{"id":sender,"is_bot":false},"chat":{"id":sender,"type":"private"},"text":"/pilsner check the build"}})
}

fn request(provider: &str, data: &Value) -> Request<Body> {
    let body = data.to_string();
    let mut post = Request::post(format!("/integrations/{provider}/events"))
        .header("content-type", "application/json");
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    let timestamp = (now_ms() / 1000).to_string();
    if provider == "signal" {
        mac.update(format!("pilsner.signal.v1:{timestamp}:").as_bytes());
    }
    mac.update(body.as_bytes());
    let proof = base16ct::lower::encode_string(&mac.finalize().into_bytes());
    post = match provider {
        "telegram" => post.header(HEADER, SECRET),
        "whatsapp" => post.header("x-hub-signature-256", format!("sha256={proof}")),
        "signal" => post
            .header("x-pilsner-timestamp", timestamp)
            .header("x-pilsner-signature", format!("v1={proof}")),
        _ => unreachable!(),
    };
    post.body(Body::from(body)).unwrap()
}

async fn check(router: &Router, req: Request<Body>, expected: StatusCode) {
    let response = router.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), expected);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    let text = std::str::from_utf8(&body).unwrap();
    for hidden in [
        SECRET,
        VERIFY,
        "check the build",
        "/pilsner",
        "15550100100",
        SENDER,
    ] {
        assert!(!text.contains(hidden));
    }
}

fn wa_message(id: &str) -> Value {
    json!({"from":"15550100100","timestamp":(now_ms()/1000).to_string(),
        "id":id,"type":"text","text":{"body":"/pilsner check the build"}})
}
fn whatsapp_batch(messages: Vec<Value>) -> Value {
    json!({"object":"whatsapp_business_account","entry":[{"changes":[{"field":"messages","value":{
        "messaging_product":"whatsapp","metadata":{"phone_number_id":PHONE},"messages":messages
    }}]}]})
}
fn signal_msg() -> Value {
    let timestamp = now_ms();
    json!({"jsonrpc":"2.0","method":"receive","params":{"account":SIGNAL,
        "envelope":{"sourceUuid":SENDER,"timestamp":timestamp,
           "dataMessage":{"timestamp":timestamp,"message":"/pilsner check the build"}}}})
}

#[test]
fn direct_rules_require_exact_identities_and_isolated_sessions() {
    let doc: Value = serde_json::from_str(&draft()).unwrap();
    for (path, replacement) in [
        ("/on/telegram.message/filters/from_users", json!(["*"])),
        ("/on/signal.message/filters/from_users", json!([])),
        (
            "/on/whatsapp.message/filters/from_users",
            json!(["015550100100"]),
        ),
        ("/on/telegram.message/connection", Value::Null),
    ] {
        let mut changed = doc.clone();
        *changed.pointer_mut(path).unwrap() = replacement;
        assert!(model::Trigger::parse("commands", &changed.to_string()).is_err());
    }
    for (key, value) in [
        ("continuation", json!("same_revision")),
        ("continuation", json!({"mode":"key","key":"shared"})),
        ("reply", json!(true)),
        ("outputs", json!({"slack.reply":{"max":1}})),
        (
            "tools",
            json!({"discord":{"connection":"chat","actions":["read"],"channels":["123"]}}),
        ),
    ] {
        let mut changed = doc.clone();
        changed["run"][key] = value;
        assert!(model::Trigger::parse("commands", &changed.to_string()).is_err());
    }
}

#[tokio::test]
async fn callbacks_verify_sender_and_destination_before_admission() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("messages.sqlite"), BOOT).unwrap();
    setup(&store);
    let router = app(&store);
    for (provider, data) in [
        ("telegram", telegram_msg(12345, 1)),
        ("whatsapp", whatsapp_batch(vec![wa_message("1")])),
        ("signal", signal_msg()),
    ] {
        let mut req = request(provider, &data);
        req.headers_mut().clear();
        check(&router, req, StatusCode::UNAUTHORIZED).await;
        let mut req = request(provider, &data);
        if provider == "telegram" {
            req.headers_mut().append(HEADER, SECRET.parse().unwrap());
        } else {
            *req.body_mut() = Body::from(format!("{} ", data));
        }
        check(&router, req, StatusCode::UNAUTHORIZED).await;
    }
    for (name, value) in [
        ("forward_origin", json!({})),
        ("sender_chat", json!({})),
        ("date", json!(now_ms() / 1000 - 600)),
        ("chat", json!({"type":"group","id":12345})),
        ("chat", json!({"type":"private","id":12346})),
        ("text", json!("please /pilsner check")),
        ("text", json!("/pilsnerx check")),
    ] {
        let mut raw = telegram_msg(12345, 22);
        raw["message"][name] = value;
        check(&router, request("telegram", &raw), StatusCode::OK).await;
    }
    let mut other = signal_msg();
    other["params"]["account"] = json!(SENDER);
    check(&router, request("signal", &other), StatusCode::OK).await;
    let mut group = signal_msg();
    group["params"]["envelope"]["dataMessage"]["groupInfo"] = json!({"groupId":"group"});
    check(&router, request("signal", &group), StatusCode::OK).await;
    let handshake = |token: &str| {
        Request::get(format!("/integrations/whatsapp/events?hub.mode=subscribe&hub.verify_token={token}&hub.challenge=00073")).body(Body::empty()).unwrap()
    };
    check(&router, handshake(SECRET), StatusCode::UNAUTHORIZED).await;
    let verified = router.clone().oneshot(handshake(VERIFY)).await.unwrap();
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(to_bytes(verified.into_body(), 1024).await.unwrap(), "00073");
    let mut malformed = wa_message("second");
    malformed["timestamp"] = json!("no");
    check(
        &router,
        request(
            "whatsapp",
            &whatsapp_batch(vec![wa_message("first"), malformed]),
        ),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let activity = store.activity(ORG, 100, 0, None).unwrap();
    assert!(activity.runs.is_empty() && activity.unmatched.is_empty());
}

async fn exercise(open: impl Fn() -> Store) {
    let store = open();
    setup(&store);
    let worker = store
        .enroll(ORG, "worker", ["fixture".into()].into())
        .unwrap();
    let router = app(&store);
    let claim = |s: &Store| s.claim(&worker.id, &worker.token, now_ms()).unwrap();
    let keys = store
        .issue_key(ORG, vec!["activity".into(), "dispatch".into()])
        .unwrap();
    let raw = telegram_msg(12345, 1);
    let telegram = || request("telegram", &raw);
    check(&router, telegram(), StatusCode::OK).await;
    let first = claim(&store).unwrap();
    assert!(first.prompt.contains("check the build") && first.prompt.contains("untrusted"));
    assert!(!first.prompt.contains("12345") && first.trigger_mcp.is_none());
    let agent = "agt_11111111111111111111111111111111";
    store
        .report(
            &worker.id,
            &first.run_id,
            &worker.token,
            Report {
                lease_token: first.lease_token,
                status: "succeeded".into(),
                output: None,
                agent_id: Some(agent.into()),
                session_available: true,
            },
            now_ms(),
        )
        .unwrap();
    let unknown = telegram_msg(99999, 9);
    check(&router, request("telegram", &unknown), StatusCode::OK).await;
    assert!(claim(&store).is_none());
    let activity = store.activity(ORG, 100, 0, None).unwrap();
    assert_eq!(activity.unmatched.len(), 1);
    let receipt = activity.unmatched[0]["receipt_id"].as_str().unwrap();
    assert!(
        !store
            .unmatched_event(ORG, &keys.token, receipt)
            .unwrap()
            .can_replay
    );
    assert!(matches!(
        store.replay_event(ORG, &keys.token, receipt),
        Err(Fault::Conflict(_))
    ));
    let mut forged = model::Event::manual(Some("12345".into()), "check".into(), Default::default());
    forged.source = "telegram.message".into();
    forged.connection = Some("telegram".into());
    assert!(store.ingest(ORG, None, "not-native", forged).is_err());
    drop(router);
    drop(store);
    let reopened = open();
    let router = app(&reopened);
    check(&router, telegram(), StatusCode::OK).await;
    assert!(claim(&reopened).is_none());
    check(
        &router,
        request("telegram", &telegram_msg(12345, 2)),
        StatusCode::OK,
    )
    .await;
    assert_eq!(claim(&reopened).unwrap().agent_id.as_deref(), Some(agent));
    check(
        &router,
        request("telegram", &telegram_msg(12346, 1)),
        StatusCode::OK,
    )
    .await;
    assert!(claim(&reopened).unwrap().agent_id.is_none());
    let batch = whatsapp_batch(vec![wa_message("A"), wa_message("a")]);
    check(&router, request("whatsapp", &batch), StatusCode::OK).await;
    check(
        &router,
        request("whatsapp", &whatsapp_batch(vec![wa_message("a")])),
        StatusCode::OK,
    )
    .await;
    let signal = signal_msg();
    for _ in 0..2 {
        check(&router, request("signal", &signal), StatusCode::OK).await;
    }
    let activity = reopened.activity(ORG, 100, 0, None).unwrap();
    assert_eq!(activity.runs.len(), 6);
    assert_eq!(
        activity
            .runs
            .iter()
            .filter(|run| run["source"] == "whatsapp.message")
            .count(),
        2
    );
    assert_eq!(
        activity
            .runs
            .iter()
            .filter(|run| run["source"] == "signal.message")
            .count(),
        1
    );
    assert_eq!(activity.unmatched.len(), 1);
    reopened
        .save_trigger(ORG, "commands", &draft().replace("12345", "99999"), Some(1))
        .unwrap();
    check(&router, request("telegram", &unknown), StatusCode::OK).await;
    check(
        &router,
        request("telegram", &telegram_msg(12345, 3)),
        StatusCode::OK,
    )
    .await;
    let activity = reopened.activity(ORG, 100, 0, None).unwrap();
    assert_eq!(activity.runs.len(), 6);
    assert_eq!(activity.unmatched.len(), 2);
}

#[tokio::test]
async fn a_rate_limited_batch_rolls_back_and_a_retry_can_still_be_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("limited.sqlite"), BOOT).unwrap();
    setup(&store);
    let router = app(&store);
    let deliver = |from, to| {
        request(
            "whatsapp",
            &whatsapp_batch(
                (from..to)
                    .map(|index: u32| wa_message(&index.to_string()))
                    .collect(),
            ),
        )
    };
    check(&router, deliver(0, 32), StatusCode::OK).await;
    check(&router, deliver(32, 59), StatusCode::OK).await;
    check(&router, deliver(59, 61), StatusCode::TOO_MANY_REQUESTS).await;
    assert_eq!(store.activity(ORG, 100, 0, None).unwrap().runs.len(), 59);
    check(&router, deliver(59, 60), StatusCode::OK).await;
    check(&router, deliver(0, 32), StatusCode::OK).await;
    assert_eq!(store.activity(ORG, 100, 0, None).unwrap().runs.len(), 60);
}

#[tokio::test]
async fn sqlite_direct_messages_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inbox.sqlite");
    exercise(|| Store::open(&path, BOOT).unwrap()).await;
    let db = rusqlite::Connection::open(&path).unwrap();
    let exposed:i64=db.query_row("SELECT COUNT(*) FROM receipts WHERE request LIKE '%check the build%' OR request LIKE '%99999%' OR request LIKE '%15550100100%'",[],|row|row.get(0)).unwrap();
    assert_eq!(exposed, 0);
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_direct_messages_survive_restart() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOT).unwrap()).await;
}
