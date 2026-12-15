use super::*;
use crate::{
    Domain,
    identity::Principal,
    license::{LicenseTerms, LicenseVerifier},
    policy::PolicyVerifier,
    signed_envelope, signing_message,
};
use axum::{body::Body, http::Request};
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use std::collections::BTreeSet;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};
use tower::ServiceExt;

const NOW: i64 = 1_785_000_000;
const CALLBACK: &str = "/v1/organizations/org/sso/oidc/oidc";

#[tokio::test]
async fn oidc_browser_callback_exchanges_pkce_code_over_tls_and_consumes_state() {
    let tmp = tempfile::tempdir().unwrap();
    let issuer_key = SigningKey::from_bytes(&[27; 32]);
    let license = LicenseTerms {
        schema: 1,
        license_id: "fixture".into(),
        organization_id: "org".into(),
        revision: 1,
        not_before: NOW - 1,
        expires_at: NOW + 900,
        max_machines: 1,
        machine_ids: BTreeSet::from(["machine".into()]),
        revoked: false,
    };
    let keys = BTreeMap::from([("fixture".into(), issuer_key.verifying_key().to_bytes())]);
    let store = Arc::new(
        Store::open(
            tmp.path().join("identity.sqlite"),
            LicenseVerifier::new(keys.clone()).unwrap(),
            PolicyVerifier::new(keys, None).unwrap(),
        )
        .unwrap(),
    );
    let body = serde_json::to_vec(&license).unwrap();
    let signature = issuer_key.sign(&signing_message(Domain::License, "fixture", &body).unwrap());
    let license = signed_envelope("fixture", &body, &signature.to_bytes()).unwrap();
    store.install_license("org", &license, NOW).unwrap();
    let user = store
        .put_user(
            "org",
            None,
            Principal {
                id: String::new(),
                user_name: "fixture-user".into(),
                display_name: None,
                external_id: None,
                active: true,
            },
            NOW,
        )
        .unwrap();
    store
        .link_identity("org", "oidc", "linked-subject", &user.id, NOW)
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let tls = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let cert = tls.cert.der().clone();
    #[allow(
        deprecated,
        reason = "loopback fixture does not require post-quantum algorithms"
    )]
    let tls_provider = tokio_rustls::rustls::crypto::ring::default_provider();
    let tls_config = ServerConfig::builder_with_provider(tls_provider.into())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.clone()],
            PrivatePkcs8KeyDer::from(tls.signing_key.serialize_der()).into(),
        )
        .unwrap();
    let client_id = "fixture:client";
    let secret = "test+/ secret";
    let signer = issuer_key;
    let provider = Provider {
        organization_id: "org".into(), id: "oidc".into(),
        protocol: Protocol::Oidc {
            issuer: origin.clone(),
            authorization_url: format!("{origin}/authorize").parse().unwrap(),
            token_url: format!("{origin}/token").parse().unwrap(),
            redirect_url: format!("https://fixture.invalid{CALLBACK}").parse().unwrap(),
            client_id: client_id.into(), client_secret: Some(secret.into()),
            jwks: serde_json::from_value(json!({"keys":[{"kty":"OKP","kid":"fixture",
                "alg":"EdDSA","use":"sig","crv":"Ed25519","x":URL_SAFE_NO_PAD.encode(signer.verifying_key().to_bytes())}]})).unwrap(),
        },
    };
    let mut sso = Sso::new(store.clone(), vec![provider], || NOW).unwrap();
    sso.outbound = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .add_root_certificate(reqwest::Certificate::from_der(cert.as_ref()).unwrap())
        .build()
        .unwrap();
    let app = sso.router();
    let start = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/organizations/org/sso/oidc/start")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::SEE_OTHER);
    let state_cookie = start.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let url: Url = start.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    let pending = store
        .sso_pending("org", "oidc", &query["state"], NOW)
        .unwrap();
    assert_eq!(
        query["code_challenge"],
        URL_SAFE_NO_PAD.encode(Sha256::digest(pending.code_verifier.as_bytes()))
    );
    let token_header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","kid":"fixture"}"#);
    let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({
        "iss":origin,"aud":[client_id],"nonce":pending.nonce,"iat":NOW,"exp":NOW + 120,"sub":"linked-subject"
    })).unwrap());
    let data = format!("{token_header}.{claims}");
    let jwt = format!(
        "{data}.{}",
        URL_SAFE_NO_PAD.encode(signer.sign(data.as_bytes()).to_bytes())
    );
    let (request_tx, request_rx) = oneshot::channel();
    let provider_task = tokio::spawn(async move {
        let socket = listener.accept().await.unwrap().0;
        let mut tls_stream = TlsAcceptor::from(Arc::new(tls_config))
            .accept(socket)
            .await
            .unwrap();
        let mut bytes = Vec::new();
        let mut buf = [0; 2048];
        loop {
            let count = tls_stream.read(&mut buf).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&buf[..count]);
            assert!(bytes.len() <= 8192);
            let request = std::str::from_utf8(&bytes).unwrap();
            if let Some((headers, body)) = request.split_once("\r\n\r\n") {
                let length: usize = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if body.len() >= length {
                    request_tx.send(request.to_owned()).unwrap();
                    break;
                }
            }
        }
        let body = json!({"id_token": jwt}).to_string();
        tls_stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        tls_stream.shutdown().await.unwrap();
    });
    let callback = |cookie: &str| {
        app.clone().oneshot(
            Request::builder()
                .uri(format!(
                    "{CALLBACK}?code=fixture-code&state={}",
                    pending.state
                ))
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(
        callback("invalid=state").await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let response = callback(state_cookie).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let request = request_rx.await.unwrap();
    let (headers, body) = request.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /token HTTP/1.1\r\n"));
    assert!(headers.lines().any(|line| line
        == format!(
            "authorization: Basic {}",
            STANDARD.encode("fixture%3Aclient:test%2B%2F+secret")
        )));
    let form: BTreeMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "fixture-code");
    assert_eq!(form["code_verifier"], pending.code_verifier);
    let token = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .find_map(|value| value.to_str().ok()?.strip_prefix("pilsner_session="))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert_eq!(
        store
            .session_identity("org", token, NOW)
            .unwrap()
            .unwrap()
            .user
            .id,
        user.id
    );
    assert_eq!(
        callback(state_cookie).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    provider_task.await.unwrap();
}
