use super::*;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};

#[test]
fn requests_use_production_destinations_and_only_generic_payloads() {
    let client = Client::new();
    let apns = apns_request(
        &client,
        ApnsEnvironment::Production,
        "test.fixture.app",
        "decaf",
        "synthetic",
    )
    .build()
    .unwrap();
    assert_eq!(
        apns.url().as_str(),
        "https://api.push.apple.com/3/device/decaf"
    );
    assert_eq!(apns.version(), reqwest::Version::HTTP_2);
    assert_eq!(apns.headers()["apns-topic"], "test.fixture.app");
    assert_eq!(apns.headers()["apns-push-type"], "alert");
    assert_eq!(apns.headers()["apns-expiration"], "0");
    let decode = |req: &reqwest::Request| -> Value {
        serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap()
    };
    assert_eq!(
        decode(&apns),
        json!({"aps":{"alert":{"title":TITLE,"body":BODY}},"pilsnerActivity":"1"})
    );
    let fcm = fcm_request(&client, "test-project", "fake:target", "synthetic")
        .build()
        .unwrap();
    assert_eq!(
        fcm.url().as_str(),
        "https://fcm.googleapis.com/v1/projects/test-project/messages:send"
    );
    assert_eq!(
        decode(&fcm),
        json!({"message":{"token":"fake:target",
        "data":{"pilsnerActivity":"1"},
        "notification":{"title":TITLE,"body":BODY},"android":{"ttl":"0s"}}})
    );
}

#[test]
fn apns_profiles_default_to_production_and_only_allow_the_explicit_sandbox() {
    let mut profile = json!({"apns": {
        "team_id": "TEAMID0000",
        "key_id": "KEYID00000",
        "topic": "test.fixture.app",
        "key_file": "/fixture-key"
    }});
    let client = Client::new();
    for (environment, expected) in [
        (None, "https://api.push.apple.com/3/device/decaf"),
        (
            Some("production"),
            "https://api.push.apple.com/3/device/decaf",
        ),
        (
            Some("sandbox"),
            "https://api.sandbox.push.apple.com/3/device/decaf",
        ),
    ] {
        if let Some(environment) = environment {
            profile["apns"]["environment"] = json!(environment);
        }
        let config = serde_json::from_value::<Profile>(profile.clone())
            .unwrap()
            .apns
            .unwrap();
        let request = apns_request(
            &client,
            config.environment,
            &config.topic,
            "decaf",
            "synthetic",
        )
        .build()
        .unwrap();
        assert_eq!(request.url().as_str(), expected);
        assert_eq!(request.headers()["apns-topic"], "test.fixture.app");
        assert_eq!(request.version(), reqwest::Version::HTTP_2);
    }
    for invalid in [
        json!("development"),
        json!("https://example.invalid"),
        Value::Null,
    ] {
        profile["apns"]["environment"] = invalid;
        assert!(serde_json::from_value::<Profile>(profile.clone()).is_err());
    }
}

#[test]
fn explicitly_invalid_devices_are_distinct_from_bad_configuration() {
    assert_eq!(
        apns_outcome(StatusCode::GONE, Some(&json!({"reason":"Unregistered"}))),
        Outcome::InvalidDevice
    );
    assert_eq!(
        apns_outcome(
            StatusCode::BAD_REQUEST,
            Some(&json!({"reason":"DeviceTokenNotForTopic"}))
        ),
        Outcome::ProviderRejected
    );
    assert_eq!(
        apns_outcome(
            StatusCode::FORBIDDEN,
            Some(&json!({"reason":"InvalidProviderToken"}))
        ),
        Outcome::InvalidCredentials
    );
    assert_eq!(
        apns_outcome(StatusCode::TOO_MANY_REQUESTS, None),
        Outcome::RateLimited
    );
    assert_eq!(
        apns_outcome(StatusCode::SERVICE_UNAVAILABLE, None),
        Outcome::ProviderUnavailable
    );
    assert_eq!(
        apns_outcome(
            StatusCode::BAD_REQUEST,
            Some(&json!({"reason":"BadDeviceToken"}))
        ),
        Outcome::ProviderRejected
    );
    let unregistered = json!({"error":{"details":[{
        "@type":"type.googleapis.com/google.firebase.fcm.v1.FcmError","errorCode":"UNREGISTERED"
    }]}});
    assert_eq!(
        fcm_outcome(StatusCode::NOT_FOUND, Some(&unregistered), "fixture"),
        Outcome::InvalidDevice
    );
    assert_eq!(
        fcm_outcome(StatusCode::NOT_FOUND, None, "fixture"),
        Outcome::ProviderRejected
    );
    assert_eq!(
        fcm_outcome(StatusCode::FORBIDDEN, Some(&unregistered), "fixture"),
        Outcome::InvalidCredentials
    );
}

#[test]
fn fcm_acceptance_requires_a_response_name_in_the_expected_project() {
    for value in [
        None,
        Some(json!({"name":""})),
        Some(json!({"name":"projects/fixture/messages/"})),
        Some(json!({"name":"projects/other/messages/opaque"})),
        Some(json!({"name":"projects/fixture/messages/one/two"})),
    ] {
        assert_eq!(
            fcm_outcome(StatusCode::OK, value.as_ref(), "fixture"),
            Outcome::ProviderRejected
        );
    }
    assert_eq!(
        fcm_outcome(
            StatusCode::OK,
            Some(&json!({
                "name":"projects/fixture/messages/0:1234%321"
            })),
            "fixture"
        ),
        Outcome::Accepted
    );
}

#[tokio::test]
async fn apns_retries_an_explicitly_expired_cached_token_once() {
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
    let key = EcdsaKeyPair::generate_pkcs8(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &aws_lc_rs::rand::SystemRandom::new(),
    )
    .unwrap();
    let provider = Apns {
        config: ApnsConfig {
            team_id: "TEAMID0000".into(),
            key_id: "KEYID00000".into(),
            topic: "test.fixture.app".into(),
            key_file: PathBuf::new(),
            environment: ApnsEnvironment::Production,
        },
        key: EncodingKey::from_ec_der(key.as_ref()),
        bearer: Mutex::new(Some(Bearer {
            value: Zeroizing::new("expired-synthetic".into()),
            expires: Instant::now() + Duration::from_secs(60),
        })),
    };
    let mut calls = 0;
    let result = provider
        .deliver(|token| {
            calls += 1;
            let result = if calls == 1 {
                assert_eq!(token.as_str(), "expired-synthetic");
                (
                    StatusCode::FORBIDDEN,
                    Some(json!({"reason":"ExpiredProviderToken"})),
                )
            } else {
                assert_eq!(token.split('.').count(), 3);
                (StatusCode::OK, None)
            };
            std::future::ready(Some(result))
        })
        .await;
    assert_eq!(calls, 2);
    assert_eq!(result, Outcome::Accepted);
}

#[test]
fn private_files_require_owner_only_mode_without_symlinks_or_hardlinks() {
    use std::io::Write;
    let folder = tempfile::tempdir().unwrap();
    let key = folder.path().join("fixture");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&key)
        .unwrap()
        .write_all(b"synthetic")
        .unwrap();
    assert_eq!(&**private_bytes(&key).unwrap(), b"synthetic");
    let link = folder.path().join("link");
    symlink(&key, &link).unwrap();
    assert!(private_bytes(&link).is_err());
    std::fs::remove_file(&link).unwrap();
    std::fs::hard_link(&key, &link).unwrap();
    assert!(private_bytes(&key).is_err());
    std::fs::remove_file(&link).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert!(private_bytes(&key).is_err());
}
