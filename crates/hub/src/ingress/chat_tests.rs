use super::*;
use crate::{
    http::router_with_integrations,
    replies::Service,
    store::{Job, NewCredential, Report, Store},
};
use axum::{body::Body, http::Request};
use ed25519_dalek::{Signer, SigningKey};
use tower::ServiceExt;

const TOKEN: &[u8] = b"synthetic-chat-signed-hook-token";
const BOOT: &str = "synthetic-chat-bootstrap";
const THREAD_A: &str = "1234567890.123456";
const THREAD_B: &str = "1234567900.123456";
const AGENT_A: &str = "agt_11111111111111111111111111111111";
const AGENT_B: &str = "agt_22222222222222222222222222222222";
const AGENT_D: &str = "agt_33333333333333333333333333333333";

fn router(store: Store, org: &str, signing: &SigningKey) -> Router {
    router_with_integrations(
        AppState {
            store,
            integration: None,
        },
        NativeIngress {
            slack: Some(Endpoint {
                org: org.into(),
                connection: "slack".into(),
                key: TOKEN.to_vec(),
            }),
            slack_bot_user: Some("BOT".into()),
            discord: Some(Endpoint {
                org: org.into(),
                connection: "discord".into(),
                key: signing.verifying_key(),
            }),
            ..Default::default()
        },
    )
}

async fn slack(
    app: &Router,
    delivery: &str,
    team: &str,
    thread: &str,
    actor: &str,
    subtype: &str,
    shift: i64,
) {
    let body = json!({"type":"event_callback","event_id":delivery,"team_id":team,
        "event":{"type":"app_mention","channel":"C1","user":actor,"thread_ts":thread,
            "subtype":subtype,"text":"<@BOT> do work"}})
    .to_string();
    let seconds = (now_ms() / 1000 + shift).to_string();
    let mut hmac = Hmac::<Sha256>::new_from_slice(TOKEN).unwrap();
    for part in [b"v0:" as &[u8], seconds.as_bytes(), b":", body.as_bytes()] {
        hmac.update(part);
    }
    let proof = base16ct::lower::encode_string(&hmac.finalize().into_bytes());
    let request = Request::post("/integrations/slack/events")
        .header("x-slack-request-timestamp", seconds)
        .header("x-slack-signature", format!("v0={proof}"))
        .body(Body::from(body))
        .unwrap();
    let expected = if actor == "BOT" || subtype == "bot_message" {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        expected
    );
}

async fn discord(
    app: &Router,
    signing: &SigningKey,
    delivery: &str,
    channel: &str,
    parent: &str,
    actor: (&str, bool),
    shift: i64,
) {
    let (actor, bot) = actor;
    let body = json!({"type":2,"id":delivery,"guild_id":"999","channel_id":channel,
        "channel":{"type":11,"id":channel,"parent_id":parent},
        "member":{"user":{"id":actor,"bot":bot}},
        "data":{"name":"pilsner","options":[{"name":"prompt","value":"do work"}]}})
    .to_string();
    let seconds = (now_ms() / 1000 + shift).to_string();
    let proof = base16ct::lower::encode_string(
        &signing
            .sign(format!("{seconds}{body}").as_bytes())
            .to_bytes(),
    );
    let request = Request::post("/integrations/discord/interactions")
        .header("x-signature-timestamp", seconds)
        .header("x-signature-ed25519", proof)
        .body(Body::from(body))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["data"]["flags"], 64);
}

fn complete(store: &Store, worker: &NewCredential, job: &Job, agent: &str) {
    store
        .report(
            &worker.id,
            &job.run_id,
            &worker.token,
            Report {
                lease_token: job.lease_token.clone(),
                status: "succeeded".into(),
                output: None,
                agent_id: Some(agent.into()),
                session_available: true,
            },
            now_ms(),
        )
        .unwrap();
}

async fn exercise(open: impl Fn() -> Store, continuation: &str) {
    let org = format!("chat-{}", uuid::Uuid::new_v4().simple());
    let store = open();
    store.create_org(&org, "Synthetic chat fixture").unwrap();
    let yaml = r#"
name: chat
on:
  slack.mention: { connection: slack, filters: { from_users: [alice, BOT], channels: [C1], pattern: do } }
  discord.mention: { connection: discord, filters: { from_users: [alice], channels: ['101'], guild: '999' } }
run:
  target: {workspace: synthetic}
  agent: {provider: fixture}
  prompt: "Request: ${{ pilsner.prompt }}"
  reply: true
"#;
    store
        .save_trigger(&org, "chat", &format!("{yaml}{continuation}"), Some(0))
        .unwrap();
    let enroll = |name| {
        store
            .enroll(&org, name, ["synthetic".into()].into())
            .unwrap()
    };
    let original = enroll("original");
    let peer = enroll("peer");
    let signing = SigningKey::from_bytes(&[89; 32]);
    let app = router(store.clone(), &org, &signing);
    let claim = |store: &Store, w: &NewCredential| store.claim(&w.id, &w.token, now_ms()).unwrap();
    slack(&app, "slack-first", "T1", THREAD_A, "alice", "", 0).await;
    let first = claim(&store, &original).unwrap();
    assert!(first.agent_id.is_none());
    assert!(first.prompt.contains("do work") && !first.prompt.contains("<@BOT>"));
    slack(&app, "slack-same-thread", "T1", THREAD_A, "alice", "", 0).await;
    assert!(claim(&store, &peer).is_none());
    slack(&app, "slack-other-thread", "T1", THREAD_B, "alice", "", 0).await;
    let other_thread = claim(&store, &peer).unwrap();
    assert!(other_thread.agent_id.is_none());
    complete(&store, &peer, &other_thread, AGENT_B);
    slack(&app, "slack-other-account", "T2", THREAD_A, "alice", "", 0).await;
    let other_account = claim(&store, &peer).unwrap();
    assert!(other_account.agent_id.is_none());
    complete(&store, &peer, &other_account, AGENT_B);
    complete(&store, &original, &first, AGENT_A);
    assert!(claim(&store, &peer).is_none());

    drop(app);
    let reopened = open();
    let app = router(reopened.clone(), &org, &signing);
    slack(&app, "slack-same-thread", "T1", THREAD_A, "alice", "", 1).await;
    slack(&app, "slack-bot", "T1", THREAD_A, "BOT", "", 0).await;
    slack(
        &app,
        "slack-bot-shape",
        "T1",
        THREAD_A,
        "alice",
        "bot_message",
        0,
    )
    .await;
    slack(
        &app,
        "slack-foreign-actor",
        "T1",
        THREAD_A,
        "mallory",
        "",
        0,
    )
    .await;
    let next = claim(&reopened, &original).unwrap();
    assert_eq!(next.agent_id.as_deref(), Some(AGENT_A));
    complete(&reopened, &original, &next, AGENT_A);
    assert!(claim(&reopened, &original).is_none());

    discord(
        &app,
        &signing,
        "discord-first",
        "201",
        "101",
        ("alice", false),
        0,
    )
    .await;
    let d_first = claim(&reopened, &peer).unwrap();
    assert!(d_first.agent_id.is_none());
    complete(&reopened, &peer, &d_first, AGENT_D);
    discord(
        &app,
        &signing,
        "discord-next",
        "201",
        "101",
        ("alice", false),
        0,
    )
    .await;
    discord(
        &app,
        &signing,
        "discord-next",
        "201",
        "101",
        ("alice", false),
        1,
    )
    .await;
    discord(
        &app,
        &signing,
        "discord-bot",
        "201",
        "101",
        ("alice", true),
        0,
    )
    .await;
    discord(
        &app,
        &signing,
        "discord-wrong-parent",
        "205",
        "102",
        ("alice", false),
        0,
    )
    .await;
    assert!(claim(&reopened, &original).is_none());
    let d_next = claim(&reopened, &peer).unwrap();
    assert_eq!(d_next.agent_id.as_deref(), Some(AGENT_D));
    complete(&reopened, &peer, &d_next, AGENT_D);
    assert!(claim(&reopened, &peer).is_none());
    discord(
        &app,
        &signing,
        "discord-independent",
        "202",
        "101",
        ("alice", false),
        0,
    )
    .await;
    let d_independent = claim(&reopened, &original).unwrap();
    assert!(d_independent.agent_id.is_none());
    complete(&reopened, &original, &d_independent, AGENT_A);

    let mut targets = std::collections::BTreeMap::new();
    for (service, connection) in [(Service::Slack, "slack"), (Service::Discord, "discord")] {
        while let Some(reply) = reopened
            .claim_reply(&org, connection, service, now_ms())
            .unwrap()
        {
            targets.insert(
                reply.run_id.clone(),
                serde_json::to_value(&reply.target).unwrap(),
            );
            reopened.finish_reply(&reply, "sent", now_ms()).unwrap();
        }
    }
    assert_eq!(targets.len(), 7);
    assert_eq!(targets[&first.run_id]["thread"], THREAD_A);
    assert_eq!(targets[&next.run_id]["thread"], THREAD_A);
    assert_eq!(targets[&other_thread.run_id]["thread"], THREAD_B);
    assert_eq!(targets[&d_next.run_id]["thread"], "201");
    assert_eq!(targets[&d_independent.run_id]["thread"], "202");
}

#[tokio::test]
async fn sqlite_signed_chat_continuation_and_reply_affinity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat.sqlite");
    exercise(|| Store::open(&path, BOOT).unwrap(), "").await;
    exercise(
        || Store::open(&path, BOOT).unwrap(),
        "  continuation: same_revision\n",
    )
    .await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_signed_chat_continuation_and_reply_affinity() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOT).unwrap(), "").await;
    exercise(
        || Store::open_postgres(&dsn, BOOT).unwrap(),
        "  continuation: same_revision\n",
    )
    .await;
}
