use crate::{provider, service};
use std::{env, future::Future, net::SocketAddrV4, path::PathBuf, sync::Arc};
use zeroize::Zeroizing;

#[tokio::test]
#[ignore = "started by tests/mobile_push_fcm_journey.py"]
async fn loopback_adapter() {
    let address = fixture_address("PILSNER_FCM_FIXTURE");
    let client = fixture_client().build().expect("fixture HTTP client");
    serve_fixture(move |token| {
        let client = client.clone();
        async move { provider::send_fixture_fcm(&client, address, &token).await }
    })
    .await;
}

#[tokio::test]
#[ignore = "started by tests/mobile_push_apns_journey.py"]
async fn loopback_apns_adapter() {
    let address = fixture_address("PILSNER_APNS_FIXTURE");
    let profile =
        PathBuf::from(env::var_os("PILSNER_APNS_FIXTURE_PROFILE").expect("fixture profile"));
    let providers =
        Arc::new(provider::Providers::load(&profile).expect("fixture provider profile"));
    let client = fixture_client()
        .http2_prior_knowledge()
        .build()
        .expect("fixture HTTP/2 client");
    serve_fixture(move |token| {
        let (client, providers) = (client.clone(), providers.clone());
        async move { providers.send_fixture_apns(&client, address, &token).await }
    })
    .await;
}

fn fixture_address(name: &str) -> SocketAddrV4 {
    let address: SocketAddrV4 = env::var(name)
        .expect("fixture address")
        .parse()
        .expect("IPv4 fixture address");
    assert!(address.ip().is_loopback());
    address
}

fn fixture_client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
}

async fn serve_fixture<F>(send: impl Fn(Zeroizing<String>) -> F + Clone + Send + 'static)
where
    F: Future<Output = service::Outcome> + Send + 'static,
{
    let home = PathBuf::from(env::var_os("PILSNER_HOME").expect("fixture home"));
    assert!(home.is_absolute());
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let endpoint = service::Endpoint::bind(&home.join("identity")).expect("fixture socket");
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("fixture shutdown signal");
    tokio::select! {
        result = service::serve_with(&endpoint, send) => result.expect("fixture adapter service"),
        _ = terminate.recv() => {}
    }
}
