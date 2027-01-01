use crate::{provider, service};
use std::{env, net::SocketAddrV4, path::PathBuf};

#[tokio::test]
#[ignore = "started by tests/mobile_push_fcm_journey.py"]
async fn loopback_adapter() {
    let home = PathBuf::from(env::var_os("PILSNER_HOME").expect("fixture home"));
    let address: SocketAddrV4 = env::var("PILSNER_FCM_FIXTURE")
        .expect("fixture address")
        .parse()
        .expect("IPv4 fixture address");
    assert!(home.is_absolute() && address.ip().is_loopback());
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let endpoint = service::Endpoint::bind(&home.join("identity")).expect("fixture socket");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("fixture HTTP client");
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("fixture shutdown signal");
    tokio::select! {
        result = service::serve_with(&endpoint, move |token| {
            let client = client.clone();
            async move { provider::send_fixture_fcm(&client, address, &token).await }
        }) => result.expect("fixture adapter service"),
        _ = terminate.recv() => {}
    }
}
