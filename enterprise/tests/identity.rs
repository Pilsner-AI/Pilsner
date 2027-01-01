use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use nornir_auth_saml::test_support::{self as saml, ResponseParams, Sign};
use pilsner_enterprise::{
    Domain,
    http::{Management, Role, ScopedCredential},
    identity::SsoPending,
    license::{LicenseTerms, LicenseVerifier},
    policy::PolicyVerifier,
    signed_envelope, signing_message,
    sso::{Protocol, Provider, Sso},
    store::Store,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tower::ServiceExt;

const NOW: i64 = 1_785_000_000;
const PROVISION: &str = "synthetic-directory-test-provisioner-token";
const SAML_IDP: &str = "https://saml.test.example/idp";
const SAML_SP: &str = "https://pilsner.test.example";
const SAML_ACS: &str = "https://pilsner.test.example/v1/organizations/org/sso/saml/saml";
const SAML_PREFIX: &str = "/v1/organizations/org/sso/saml";
const SCIM: &str = "/v1/organizations/org/scim/v2";

async fn call(app: &Router, method: &str, url: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(url)
        .header(header::AUTHORIZATION, format!("Bearer {PROVISION}"))
        .header(header::CONTENT_TYPE, "application/scim+json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    if status == StatusCode::NO_CONTENT {
        return (status, Value::Null);
    }
    let bytes = to_bytes(response.into_body(), 32 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

#[test]
fn oidc_verifies_issuer_audience_nonce_signature_and_time() {
    let signer = SigningKey::from_bytes(&[27; 32]);
    let expected_issuer = "https://oidc.test.example";
    let prefix = "https://pilsner.test.example";
    let provider = Provider {
        organization_id: "org".into(), id: "oidc".into(),
        protocol: Protocol::Oidc {
            issuer: expected_issuer.into(),
            authorization_url: format!("{expected_issuer}/authorize").parse().unwrap(),
            token_url: format!("{expected_issuer}/token").parse().unwrap(),
            redirect_url: format!("{prefix}/v1/organizations/org/sso/oidc/oidc").parse().unwrap(),
            client_id: "test-client".into(), client_secret: None,
            jwks: serde_json::from_value(json!({
                "keys": [{"kty":"OKP","kid":"synthetic","alg":"EdDSA","use":"sig","crv":"Ed25519","x":URL_SAFE_NO_PAD.encode(signer.verifying_key().to_bytes())}]
            })).unwrap(),
        },
    };
    let pending = SsoPending {
        state: "syntheticstate".into(),
        nonce: "syntheticnonce".into(),
        code_verifier: "syntheticpkceverifier".into(),
    };
    let sign = |iss: &str, aud: &str, nonce: &str, expires: i64, key: &SigningKey| {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","kid":"synthetic","typ":"JWT"}"#);
        let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({
            "iss":iss,"aud":[aud],"nonce":nonce,"iat":NOW,"exp":expires,"sub":"directory-subject"
        })).unwrap());
        let data = format!("{header}.{claims}");
        format!(
            "{data}.{}",
            URL_SAFE_NO_PAD.encode(key.sign(data.as_bytes()).to_bytes())
        )
    };
    let url: url::Url = provider
        .authorization_url(&pending, NOW)
        .unwrap()
        .parse()
        .unwrap();
    let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["state"], pending.state);
    assert!(!url.as_str().contains(&pending.code_verifier));
    let token = sign(
        expected_issuer,
        "test-client",
        &pending.nonce,
        NOW + 120,
        &signer,
    );
    assert_eq!(
        provider.verify_oidc(&token, &pending, NOW).unwrap(),
        "directory-subject"
    );
    for token in [
        sign(
            "https://bad.test.example",
            "test-client",
            &pending.nonce,
            NOW + 120,
            &signer,
        ),
        sign(expected_issuer, "wrong", &pending.nonce, NOW + 120, &signer),
        sign(expected_issuer, "test-client", "wrong", NOW + 120, &signer),
        sign(
            expected_issuer,
            "test-client",
            &pending.nonce,
            NOW + 120,
            &SigningKey::from_bytes(&[26; 32]),
        ),
    ] {
        assert!(provider.verify_oidc(&token, &pending, NOW).is_err());
    }
    assert!(provider.verify_oidc(&token, &pending, NOW + 120).is_err());
}

fn store() -> (tempfile::TempDir, Arc<Store>) {
    let tmp = tempfile::tempdir().unwrap();
    let key = SigningKey::from_bytes(&[71; 32]);
    let map = BTreeMap::from([("synthetic".into(), key.verifying_key().to_bytes())]);
    let store = Store::open(
        tmp.path().join("sso.sqlite"),
        LicenseVerifier::new(map.clone()).unwrap(),
        PolicyVerifier::new(map, None).unwrap(),
    )
    .unwrap();
    let terms = LicenseTerms {
        schema: 1,
        license_id: "synthetic-license".into(),
        organization_id: "org".into(),
        revision: 1,
        not_before: NOW - 60,
        expires_at: NOW + 3600,
        max_machines: 1,
        machine_ids: BTreeSet::from(["machine".into()]),
        revoked: false,
    };
    let payload = serde_json::to_vec(&terms).unwrap();
    let signature = key.sign(&signing_message(Domain::License, "synthetic", &payload).unwrap());
    store
        .install_license(
            "org",
            &signed_envelope("synthetic", &payload, &signature.to_bytes()).unwrap(),
            NOW,
        )
        .unwrap();
    (tmp, Arc::new(store))
}

#[tokio::test]
async fn scim_discovery_is_scoped_and_describes_only_supported_mappings() {
    let (_tmp, store) = store();
    let credential = ScopedCredential::new(
        "org".into(),
        Role::Provisioner,
        &base16ct::lower::encode_string(&Sha256::digest(PROVISION)),
    )
    .unwrap();
    let app = Management::with_clock(store, vec![credential], || NOW)
        .unwrap()
        .router();
    let get = async |path: &str| call(&app, "GET", &format!("{SCIM}/{path}"), Value::Null).await;
    let (status, types) = get("ResourceTypes").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(types["totalResults"], 2);
    assert_eq!(
        types["schemas"][0],
        "urn:ietf:params:scim:api:messages:2.0:ListResponse"
    );
    let (status, schemas) = get("Schemas").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(schemas["totalResults"], 2);
    for item in types["Resources"].as_array().unwrap() {
        let name = item["id"].as_str().unwrap();
        let urn = item["schema"].as_str().unwrap();
        assert_eq!(urn, format!("urn:ietf:params:scim:schemas:core:2.0:{name}"));
        let endpoint = item["endpoint"].as_str().unwrap();
        assert_eq!(endpoint, format!("/{name}s"));
        assert_eq!(get(&format!("ResourceTypes/{name}")).await.1, *item);
        let (status, schema) = get(&format!("Schemas/{}", urn.replace(':', "%3A"))).await;
        assert_eq!(status, StatusCode::OK);
        assert!(schemas["Resources"].as_array().unwrap().contains(&schema));
        assert_eq!(schema["id"], urn);
        assert_eq!(schema["meta"]["location"], format!("{SCIM}/Schemas/{urn}"));
        let fields = schema["attributes"].as_array().unwrap();
        assert!(
            !fields
                .iter()
                .any(|attr| matches!(attr["name"].as_str(), Some("password" | "emails")))
        );
        let attr = |field| fields.iter().find(|a| a["name"] == field).unwrap();
        match name {
            "User" => {
                assert_eq!(attr("userName")["required"], true);
                assert_eq!(attr("active")["type"], "boolean");
            }
            "Group" => {
                assert_eq!(attr("displayName")["required"], true);
                assert_eq!(attr("members")["multiValued"], true);
                let sub = attr("members")["subAttributes"].as_array().unwrap();
                let reference = sub.iter().find(|a| a["name"] == "$ref").unwrap();
                assert_eq!(reference["referenceTypes"], json!(["User"]));
            }
            _ => panic!("Unexpected directory resource"),
        }
        assert_eq!(
            get(endpoint.trim_start_matches('/')).await.1["totalResults"],
            0
        );
    }
    for path in ["Schemas", "ResourceTypes"] {
        let (_, page) = get(&format!("{path}?startIndex=2&count=1")).await;
        assert_eq!(
            (page["startIndex"].as_u64(), page["itemsPerPage"].as_u64()),
            (Some(2), Some(1))
        );
        assert_eq!(page["totalResults"], 2);
        let (status, error) = get(&format!("{path}/unknown")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["status"], "404");
        let (status, error) = get(&format!("{path}?filter=id%20eq%20%22User%22")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(error["scimType"], "invalidFilter");
        let other = format!("/v1/organizations/other/scim/v2/{path}");
        assert_eq!(
            call(&app, "GET", &other, Value::Null).await.0,
            StatusCode::FORBIDDEN
        );
    }
}

#[tokio::test]
async fn scim_creation_returns_a_followable_resource_location() {
    let (_tmp, store) = store();
    let credential = ScopedCredential::new(
        "org".into(),
        Role::Provisioner,
        &base16ct::lower::encode_string(&Sha256::digest(PROVISION)),
    )
    .unwrap();
    let app = Management::with_clock(store, vec![credential], || NOW)
        .unwrap()
        .router();
    for (collection, schema, body) in [
        (
            "Users",
            "User",
            json!({"userName":"location-fixture@example.test"}),
        ),
        ("Groups", "Group", json!({"displayName":"Location Fixture"})),
    ] {
        let collection_path = format!("{SCIM}/{collection}");
        let create = Request::builder()
            .method("POST")
            .uri(&collection_path)
            .header(header::AUTHORIZATION, format!("Bearer {PROVISION}"))
            .header(header::CONTENT_TYPE, "application/scim+json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(create).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/scim+json"
        );
        let location = response
            .headers()
            .get(header::LOCATION)
            .expect("SCIM creation must include the new resource URI")
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(response.headers()[header::CONTENT_LOCATION], location);
        let bytes = to_bytes(response.into_body(), 32 * 1024).await.unwrap();
        let created: Value = serde_json::from_slice(&bytes).unwrap();
        let id = created["id"].as_str().unwrap();
        assert_eq!(location, format!("{collection_path}/{id}"));
        assert_eq!(created["meta"]["location"], location);
        assert_eq!(created["meta"]["resourceType"], schema);
        let (status, read) = call(&app, "GET", &location, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(read, created);
    }
}

#[tokio::test]
async fn scim_group_reads_honor_entra_members_exclusion() {
    let (_tmp, store) = store();
    let credential = ScopedCredential::new(
        "org".into(),
        Role::Provisioner,
        &base16ct::lower::encode_string(&Sha256::digest(PROVISION)),
    )
    .unwrap();
    let app = Management::with_clock(store, vec![credential], || NOW)
        .unwrap()
        .router();
    let (status, user) = call(
        &app,
        "POST",
        &format!("{SCIM}/Users"),
        json!({"userName":"fixture@example.test"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let groups = format!("{SCIM}/Groups");
    let (status, group) = call(
        &app,
        "POST",
        &groups,
        json!({"displayName":"Fixture Team","members":[{"value":user["id"]}]}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(group["members"][0]["value"], user["id"]);
    let group_path = format!("{groups}/{}", group["id"].as_str().unwrap());

    let (status, direct) = call(
        &app,
        "GET",
        &format!("{group_path}?excludedAttributes=members"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut projected = group.clone();
    projected.as_object_mut().unwrap().remove("members");
    assert_eq!(direct, projected);

    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("excludedAttributes", "members")
        .append_pair("filter", r#"displayName eq "Fixture Team""#)
        .append_pair("startIndex", "1")
        .append_pair("count", "1")
        .finish();
    let (status, list) = call(&app, "GET", &format!("{groups}?{query}"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["totalResults"], 1);
    assert_eq!(list["itemsPerPage"], 1);
    assert_eq!(list["Resources"], json!([projected]));

    let (status, full) = call(&app, "GET", &group_path, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(full, group);
}

#[tokio::test]
async fn scim_and_saml_provision_group_authenticate_deprovision_and_revoke() {
    let (_tmp, store) = store();
    let credential = ScopedCredential::new(
        "org".into(),
        Role::Provisioner,
        &base16ct::lower::encode_string(&Sha256::digest(PROVISION)),
    )
    .unwrap();
    let provider = Provider {
        organization_id: "org".into(),
        id: "saml".into(),
        protocol: Protocol::Saml {
            idp_entity_id: SAML_IDP.into(),
            idp_sso_url: format!("{SAML_IDP}/login").parse().unwrap(),
            sp_entity_id: SAML_SP.into(),
            acs_url: SAML_ACS.parse().unwrap(),
            idp_certificates: vec![saml::idp_cert_b64()],
        },
    };
    let app = Management::with_clock(store.clone(), vec![credential], || NOW)
        .unwrap()
        .router()
        .merge(
            Sso::new(store.clone(), vec![provider], || NOW)
                .unwrap()
                .router(),
        );
    let users = format!("{SCIM}/Users");
    let groups = format!("{SCIM}/Groups");
    let (status, user) = call(
        &app,
        "POST",
        &users,
        json!({"userName":"team.member","active":true}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let user_id = user["id"].as_str().unwrap();
    let user_path = format!("{users}/{user_id}");
    store
        .link_identity("org", "saml", "persistent-subject", user_id, NOW)
        .unwrap();
    let (status, group) = call(
        &app,
        "POST",
        &groups,
        json!({"displayName":"Team","members":[{"value":user_id}]}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let group_id = group["id"].as_str().unwrap();
    let group_path = format!("{groups}/{group_id}");
    assert_eq!(
        call(
            &app,
            "GET",
            "/v1/organizations/another/scim/v2/Users",
            Value::Null
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, "GET", "/v1/organizations/org/audit", Value::Null)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("filter", r#"userName eq "team.member""#)
        .finish();
    let (_, list) = call(&app, "GET", &format!("{users}?{query}"), Value::Null).await;
    assert_eq!(list["totalResults"], 1);
    let challenge = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{SAML_PREFIX}/start"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(challenge.status(), StatusCode::SEE_OTHER);
    let state_cookie = challenge.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let state = state_cookie.split_once('=').unwrap().1;
    let pending = store.sso_pending("org", "saml", state, NOW).unwrap();
    let mut params = ResponseParams::new(SAML_IDP, "persistent-subject", SAML_SP, SAML_ACS, NOW);
    params.in_response_to = Some(pending.nonce.clone());
    let signed = saml::encode(&saml::sign_response(
        &saml::response_xml(&params),
        Sign::Assertion,
    ));
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("SAMLResponse", &signed)
        .append_pair("RelayState", state)
        .finish();
    let callback = |cookie: &str| {
        app.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("{SAML_PREFIX}/saml"))
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body.clone()))
                .unwrap(),
        )
    };
    assert_eq!(
        callback("bad=cookie").await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let response = callback(state_cookie).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let session_cookie = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("pilsner_session="))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let session = session_cookie.split_once('=').unwrap().1;
    let read_session = || {
        app.clone().oneshot(
            Request::builder()
                .uri("/v1/organizations/org/sso/session")
                .header(header::COOKIE, session_cookie)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let current = read_session().await.unwrap();
    assert_eq!(current.status(), StatusCode::OK);
    assert_eq!(current.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        store
            .session_identity("org", session, NOW)
            .unwrap()
            .unwrap()
            .groups,
        BTreeSet::from([group_id.into()])
    );
    assert_eq!(
        callback(state_cookie).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    let patch_schema = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
    let remove = json!({"schemas":[patch_schema],"Operations":[{"op":"remove","path":format!("members[value eq \"{user_id}\"]")}]});
    assert_eq!(
        call(&app, "PATCH", &group_path, remove).await.0,
        StatusCode::OK
    );
    assert!(
        store
            .session_identity("org", session, NOW)
            .unwrap()
            .unwrap()
            .groups
            .is_empty()
    );
    let group_schema = "urn:ietf:params:scim:schemas:core:2.0:Group";
    let user_schema = "urn:ietf:params:scim:schemas:core:2.0:User";
    let add = json!({"schemas":[patch_schema],"Operations":[{
        "op":"add","path":format!("{group_schema}:members"),"value":[{"value":user_id}]
    }]});
    assert_eq!(
        call(&app, "PATCH", &group_path, add).await.0,
        StatusCode::OK
    );
    assert_eq!(
        store
            .session_identity("org", session, NOW)
            .unwrap()
            .unwrap()
            .groups,
        BTreeSet::from([group_id.into()])
    );
    let remove = json!({"schemas":[patch_schema],"Operations":[{
        "op":"remove","path":format!("{group_schema}:members[value eq \"{user_id}\"]")
    }]});
    assert_eq!(
        call(&app, "PATCH", &group_path, remove).await.0,
        StatusCode::OK
    );
    assert!(
        store
            .session_identity("org", session, NOW)
            .unwrap()
            .unwrap()
            .groups
            .is_empty()
    );

    let wrong_schema = json!({"schemas":[patch_schema],"Operations":[
        {"op":"replace","path":"active","value":false},
        {"op":"replace","path":format!("{group_schema}:active"),"value":false}
    ]});
    let (status, error) = call(&app, "PATCH", &user_path, wrong_schema).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["scimType"], "invalidValue");
    assert!(
        store
            .session_identity("org", session, NOW)
            .unwrap()
            .is_some()
    );

    let disable = json!({"schemas":[patch_schema],"Operations":[{
        "op":"replace","path":format!("{user_schema}:active"),"value":false
    }]});
    assert_eq!(
        call(&app, "PATCH", &user_path, disable).await.0,
        StatusCode::OK
    );
    assert_eq!(
        read_session().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(
        store
            .session_identity("org", session, NOW)
            .unwrap()
            .is_none()
    );
    let enable =
        json!({"schemas":[patch_schema],"Operations":[{"op":"replace","value":{"active":true}}]});
    assert_eq!(
        call(&app, "PATCH", &user_path, enable).await.0,
        StatusCode::OK
    );
    // Reactivation requires a fresh sign-in; the old browser cookie stays revoked.
    assert_eq!(
        read_session().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(
        store
            .session_identity("org", session, NOW)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .audit_events("org", 0, 100)
            .unwrap()
            .iter()
            .any(|event| event.kind == "user_deprovisioned"
                && event.object_id.as_deref() == Some(user_id))
    );
    let sign_in_again = || async {
        let pending = store.begin_sso("org", "saml", NOW).unwrap();
        let mut params =
            ResponseParams::new(SAML_IDP, "persistent-subject", SAML_SP, SAML_ACS, NOW);
        params.in_response_to = Some(pending.nonce);
        let signed = saml::encode(&saml::sign_response(
            &saml::response_xml(&params),
            Sign::Assertion,
        ));
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("SAMLResponse", &signed)
            .append_pair("RelayState", &pending.state)
            .finish();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("{SAML_PREFIX}/saml"))
                    .header(
                        header::COOKIE,
                        format!("pilsner_sso_state={}", pending.state),
                    )
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/console?org=org");
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap())
            .find_map(|value| value.strip_prefix("pilsner_session="))
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    };
    let browser_session = sign_in_again().await;
    let active_session = sign_in_again().await;
    let sign_out = |confirm| {
        let mut req = Request::builder()
            .method("DELETE")
            .uri("/v1/organizations/org/sso/session")
            .header(header::COOKIE, format!("pilsner_session={browser_session}"));
        if confirm {
            req = req.header("x-pilsner-request", "sign-out");
        }
        app.clone().oneshot(req.body(Body::empty()).unwrap())
    };
    assert_eq!(
        sign_out(false).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert!(
        store
            .session_identity("org", &browser_session, NOW)
            .unwrap()
            .is_some()
    );
    let signed_out = sign_out(true).await.unwrap();
    assert_eq!(signed_out.status(), StatusCode::NO_CONTENT);
    assert!(
        signed_out.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert!(
        store
            .session_identity("org", &browser_session, NOW)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .session_identity("org", &active_session, NOW)
            .unwrap()
            .is_some()
    );

    let pending = store.begin_sso("org", "saml", NOW).unwrap();
    assert_eq!(
        call(
            &app,
            "DELETE",
            &format!("/v1/organizations/org/identity-links/saml/{user_id}"),
            Value::Null
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    store.unlink_identity("org", "saml", user_id, NOW).unwrap();
    assert!(
        store
            .session_identity("org", &active_session, NOW)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .sso_pending("org", "saml", &pending.state, NOW)
            .is_err()
    );
    assert!(store.user("org", user_id, NOW).unwrap().active);
    store
        .link_identity("org", "saml", "replacement-subject", user_id, NOW)
        .unwrap();
    assert_eq!(
        call(&app, "DELETE", &user_path, Value::Null).await.0,
        StatusCode::NO_CONTENT
    );
}
