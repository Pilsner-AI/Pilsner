use super::*;
use crate::http::{LoginOrigin, router_with_integrations};
use axum::{Router, body::to_bytes, http::Request, routing::get};
use ed25519_dalek::{Signer, SigningKey};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

const BOOTSTRAP: &str = "synthetic-attachment-bootstrap";
const SLACK_KEY: &[u8] = b"fixture-attachment-slack-signing-key";
const PRIVATE: &str = "fixture-private-provider-locator";
const FILE: &[u8] = b"fixture bytes";

async fn claim(app: &Router, worker: &crate::store::NewCredential) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::post(format!("/v1/workers/{}/claim", worker.id))
                .header(header::AUTHORIZATION, format!("Bearer {}", worker.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let data = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
    serde_json::from_slice::<Value>(&data).unwrap()["job"].clone()
}

fn part(url: &str) -> &str {
    url.strip_prefix("https://fixture.example").unwrap()
}

async fn fetch(app: &Router, method: Method, url: &str) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(url)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn discord(app: &Router, sign: &SigningKey, delivery: &str) {
    let files = [
        ("1", "report/\u{2603}.csv", "good", FILE.len()),
        ("2", "too-large.bin", "oversize", FILE.len()),
        ("3", "missing.bin", "missing", FILE.len()),
        ("4", "redirected.bin", "redirect", FILE.len()),
        ("5", "ignored.bin", "ignored", MAX_BYTES + 1),
    ];
    let mut resolved = serde_json::Map::new();
    let mut options = Vec::new();
    for (id, name, loc, size) in files {
        resolved.insert(
            id.into(),
            json!({"id":id,"filename":name,"content_type":"text/csv",
            "url":format!("https://cdn.discordapp.com/attachments/1/2/{loc}?secret={PRIVATE}"),
            "size":size}),
        );
        options.push(json!({"type":11,"name":name,"value":id}));
    }
    let body = json!({"id":delivery,"type":2,"user":{"id":"alice"},"data":{"name":"pilsner","options":options,
        "resolved":{"attachments":resolved}}})
    .to_string();
    let at = (now_ms() / 1000).to_string();
    let signature =
        base16ct::lower::encode_string(&sign.sign(format!("{at}{body}").as_bytes()).to_bytes());
    let response = app
        .clone()
        .oneshot(
            Request::post("/integrations/discord/interactions")
                .header("x-signature-ed25519", signature)
                .header("x-signature-timestamp", at)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

async fn slack(app: &Router) {
    let body = json!({"type":"event_callback","event_id":"slack-file",
        "event":{"type":"app_mention","user":"alice","files":[{
            "id":"F123","name":"private.bin","mimetype":"application/octet-stream",
            "url_private_download":format!("https://files.slack.com/files-pri/T1-F123/download?secret={PRIVATE}"),
            "size":FILE.len(),
        }]}}).to_string();
    let at = (now_ms() / 1000).to_string();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(SLACK_KEY).unwrap();
    mac.update(format!("v0:{at}:{body}").as_bytes());
    let signature = base16ct::lower::encode_string(&mac.finalize().into_bytes());
    let response = app
        .clone()
        .oneshot(
            Request::post("/integrations/slack/events")
                .header("x-slack-signature", format!("v0={signature}"))
                .header("x-slack-request-timestamp", at)
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

async fn exercise(open: impl Fn() -> Store) {
    let store = open();
    let org = format!("attachments-{}", uuid::Uuid::new_v4().simple());
    store
        .create_org(&org, "Synthetic attachment fixture")
        .unwrap();
    store.save_trigger(&org, "check",
        "name: check\non:\n  discord.mention: { filters: { from_users: [alice] } }\n  slack.mention: { filters: { from_users: [alice] } }\nrun:\n  target: {workspace: synthetic}\n  agent: {provider: fixture}\n  prompt: fixture\n  max_runtime: 3m\n", Some(0)).unwrap();
    let worker = store
        .enroll(&org, "runner", ["synthetic".into()].into())
        .unwrap();
    let signed = SigningKey::from_bytes(&[71; 32]);
    let native = NativeIngress::attachment_fixture(&org, signed.verifying_key(), SLACK_KEY);
    let hits = Arc::new(AtomicUsize::new(0));
    let sink = hits.clone();
    let upstream = Router::new().route(
        "/{*path}",
        get(
            move |Path(path): Path<String>, headers: axum::http::HeaderMap| {
                let sink = sink.clone();
                async move {
                    sink.fetch_add(1, Ordering::Relaxed);
                    assert_eq!(headers[header::ACCEPT_ENCODING], "identity");
                    let tail = path.rsplit('/').next().unwrap();
                    if tail == "download" {
                        assert_eq!(
                            headers[header::AUTHORIZATION],
                            "Bearer synthetic-test-slack-token"
                        );
                    } else {
                        assert!(!headers.contains_key(header::AUTHORIZATION));
                    }
                    match tail {
                        "missing" => (StatusCode::NOT_FOUND, PRIVATE).into_response(),
                        "redirect" => (
                            StatusCode::FOUND,
                            [(header::LOCATION, "/attachments/1/2/unexpected")],
                            PRIVATE,
                        )
                            .into_response(),
                        "oversize" => (StatusCode::OK, vec![0; MAX_BYTES + 1]).into_response(),
                        "good" | "download" => {
                            ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], FILE)
                                .into_response()
                        }
                        _ => panic!("unexpected provider request"),
                    }
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = Fixture(
        format!("http://{}", listener.local_addr().unwrap())
            .parse()
            .unwrap(),
    );
    let server = tokio::spawn(axum::serve(listener, upstream).into_future());
    let app = |store: Store, native| {
        router_with_integrations(
            AppState {
                store,
                integration: None,
            },
            native,
        )
        .layer(Extension(
            LoginOrigin::new(
                Some("https://fixture.example"),
                "127.0.0.1:1".parse().unwrap(),
            )
            .unwrap(),
        ))
        .layer(Extension(fixture.clone()))
    };
    let first_app = app(store, native.clone());
    discord(&first_app, &signed, "first").await;
    discord(&first_app, &signed, "first").await;
    discord(&first_app, &signed, "second").await;
    slack(&first_app).await;
    let first = claim(&first_app, &worker).await;
    let second = claim(&first_app, &worker).await;
    let slack = claim(&first_app, &worker).await;
    assert!(claim(&first_app, &worker).await.is_null());
    assert!(!first.to_string().contains(PRIVATE));
    assert_eq!(first["prompt"], "fixture");
    let files = first["attachments"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    let find = |name: &str| files.iter().find(|file| file["filename"] == name).unwrap();
    let good = find("report__.csv");
    assert_eq!(good["content_type"], "text/csv");
    assert_eq!(good["size"], FILE.len());
    let url = part(good["url"].as_str().unwrap());
    drop(first_app);
    let reopened = app(open(), native.clone());
    assert_eq!(
        fetch(&reopened, Method::HEAD, url).await.status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    let unsigned = url.split('?').next().unwrap();
    assert_eq!(
        fetch(&reopened, Method::GET, unsigned).await.status(),
        StatusCode::NOT_FOUND
    );
    for bad in [
        url.replace("signature=", "signature=0"),
        format!("{url}&expires=1"),
        url.replace(
            first["run_id"].as_str().unwrap(),
            second["run_id"].as_str().unwrap(),
        ),
    ] {
        assert_eq!(
            fetch(&reopened, Method::GET, &bad).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    // The receipt must match independently of the signature.
    use sha2::Digest;
    let attachment = good["id"].as_str().unwrap();
    let other_job = second["run_id"].as_str().unwrap();
    let (expires, _) = query(url.split_once('?').map(|(_, query)| query)).unwrap();
    let key = sha2::Sha256::digest(BOOTSTRAP);
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&key).unwrap();
    mac.update(
        format!("paseo-hub/attachment-download/v1\0{attachment}\0{other_job}\0{expires}")
            .as_bytes(),
    );
    let signature = base16ct::lower::encode_string(&mac.finalize().into_bytes());
    let unrelated = format!(
        "/agent-executions/{other_job}/attachments/{attachment}?expires={expires}&signature={signature}"
    );
    assert_eq!(
        fetch(&reopened, Method::GET, &unrelated).await.status(),
        StatusCode::NOT_FOUND
    );

    let disabled = app(open(), NativeIngress::default());
    assert_eq!(
        fetch(&disabled, Method::GET, url).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(hits.load(Ordering::Relaxed), 0);
    let response = fetch(&reopened, Method::GET, url).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"report__.csv\""
    );
    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/plain");
    assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(
        to_bytes(response.into_body(), MAX_BYTES)
            .await
            .unwrap()
            .as_ref(),
        FILE
    );
    for name in ["too-large.bin", "missing.bin", "redirected.bin"] {
        let response = fetch(
            &reopened,
            Method::GET,
            part(find(name)["url"].as_str().unwrap()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert!(
            !body
                .windows(PRIVATE.len())
                .any(|segment| segment == PRIVATE.as_bytes())
        );
    }
    let slack_url = part(slack["attachments"][0]["url"].as_str().unwrap());
    assert_eq!(
        fetch(&reopened, Method::GET, slack_url).await.status(),
        StatusCode::OK
    );
    assert_eq!(hits.load(Ordering::Relaxed), 5);

    let store = open();
    let job = first["run_id"].as_str().unwrap();
    let id = good["id"].as_str().unwrap();
    let parsed = query(url.split_once('?').map(|(_, query)| query)).unwrap();
    let clock = now_ms();
    assert!(matches!(
        store.attachment(
            (job, id),
            (parsed.0, &parsed.1),
            &ProjectGrants::default(),
            parsed.0 * 1000
        ),
        Err(Fault::NotFound)
    ));
    assert!(matches!(
        store.attachment(
            (job, id),
            (parsed.0, &parsed.1),
            &ProjectGrants::default(),
            clock + 31_000
        ),
        Err(Fault::NotFound)
    ));
    store
        .report(
            &worker.id,
            job,
            &worker.token,
            crate::store::Report {
                lease_token: first["lease_token"].as_str().unwrap().into(),
                status: "succeeded".into(),
                output: None,
                agent_id: None,
                session_available: false,
            },
            now_ms(),
        )
        .unwrap();
    assert_eq!(
        fetch(&reopened, Method::GET, url).await.status(),
        StatusCode::NOT_FOUND
    );
    store.revoke_worker(&org, &worker.id).unwrap();
    assert_eq!(
        fetch(&reopened, Method::GET, slack_url).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(hits.load(Ordering::Relaxed), 5);
    server.abort();
}

#[tokio::test]
async fn sqlite_execution_attachments_are_receipt_scoped_and_bounded() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("attachments.sqlite");
    exercise(|| Store::open(&db, BOOTSTRAP).unwrap()).await;
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
async fn postgres_execution_attachments_are_receipt_scoped_and_bounded() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap()).await;
}
