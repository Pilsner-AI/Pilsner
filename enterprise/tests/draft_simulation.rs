use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    enrollment::{EnrollmentProof, enrollment_message},
    gate::{Restriction, Scope},
    http::{Management, Role, ScopedCredential},
    license::{LicenseTerms, LicenseVerifier},
    policy::{Effect, PolicyLease, PolicyVerifier, Rule},
    signed_envelope, signing_message,
    store::Store,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};
use tower::ServiceExt;

const ADMIN: &str = "synthetic-draft-admin-credential-for-tests";
const READER: &str = "synthetic-draft-reader-credential-for-tests";
const ORG: &str = "alpha";
const MACHINE: &str = "one";

fn key() -> SigningKey {
    SigningKey::from_bytes(&[18; 32])
}

fn sign(domain: Domain, value: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(value).unwrap();
    let signature = key()
        .sign(&signing_message(domain, "fixture", &bytes).unwrap())
        .to_bytes();
    signed_envelope("fixture", &bytes, &signature).unwrap()
}

fn rule(resource: &str, effect: Effect) -> Rule {
    Rule {
        subject: "*".into(),
        action: "agent_prompt".into(),
        resource: resource.into(),
        effect,
    }
}

fn store(path: &Path, now: i64, enroll: bool) -> Store {
    let signing = key();
    let keys = BTreeMap::from([("fixture".into(), signing.verifying_key().to_bytes())]);
    let store = Store::open(
        path,
        LicenseVerifier::new(keys.clone()).unwrap(),
        PolicyVerifier::new(keys, None).unwrap(),
    )
    .unwrap();
    store
        .install_license(
            ORG,
            &sign(
                Domain::License,
                &LicenseTerms {
                    schema: 1,
                    license_id: "license".into(),
                    organization_id: ORG.into(),
                    revision: 1,
                    not_before: now,
                    expires_at: now + 600,
                    max_machines: 2,
                    machine_ids: BTreeSet::from([MACHINE.into(), "empty".into()]),
                    revoked: false,
                },
            ),
            now,
        )
        .unwrap();
    store
        .install_policy(
            ORG,
            MACHINE,
            &sign(
                Domain::PolicyLease,
                &PolicyLease {
                    schema: 1,
                    license_id: "license".into(),
                    organization_id: ORG.into(),
                    machine_id: MACHINE.into(),
                    license_revision: 1,
                    revision: 7,
                    issued_at: now,
                    expires_at: now + 300,
                    rules: vec![
                        rule("repo/original", Effect::Allow),
                        rule("repo/denied", Effect::Deny),
                    ],
                    restrictions: vec![
                        Restriction {
                            scope: Scope::Organization,
                            rule: rule("repo/safe/*", Effect::Allow),
                            live_approval: false,
                        },
                        Restriction {
                            scope: Scope::Organization,
                            rule: rule("repo/denied", Effect::Allow),
                            live_approval: false,
                        },
                        Restriction {
                            scope: Scope::Group("review".into()),
                            rule: rule("repo/safe/*", Effect::Allow),
                            live_approval: true,
                        },
                    ],
                },
            ),
            now,
        )
        .unwrap();
    if enroll {
        let token = store.mint_enrollment(ORG, MACHINE, 30, now).unwrap();
        let machine_key = SigningKey::from_bytes(&[66; 32]);
        let public = machine_key.verifying_key().to_bytes();
        let proof = EnrollmentProof {
            public_key: public.iter().map(|byte| format!("{byte:02x}")).collect(),
            signature: URL_SAFE_NO_PAD.encode(
                machine_key
                    .sign(&enrollment_message(ORG, MACHINE, &token, &public).unwrap())
                    .to_bytes(),
            ),
            token,
        };
        store
            .complete_enrollment(ORG, MACHINE, &proof, now)
            .unwrap();
    }
    store
}

fn example(resource: &str) -> Value {
    json!({
        "example":{"subject":"person","action":"agent_prompt","resource":resource},
        "draft":{"rules":[rule("repo/*",Effect::Allow)]}
    })
}

#[tokio::test]
async fn draft_http_is_admin_only_and_cannot_weaken_installed_layers() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(store(&tmp.path().join("managed.sqlite"), 100, true));
    let audit = store.audit_events(ORG, 0, 100).unwrap();
    let credential = |role, key: &str| {
        ScopedCredential::new(
            ORG.into(),
            role,
            &base16ct::lower::encode_string(&Sha256::digest(key)),
        )
        .unwrap()
    };
    let app = Management::with_clock(
        store.clone(),
        vec![
            credential(Role::Administrator, ADMIN),
            credential(Role::Reader, READER),
        ],
        || 100,
    )
    .unwrap()
    .router();
    let call = |org: &str, machine: &str, key: Option<&str>, value: Value| {
        let app = app.clone();
        let mut request = Request::post(format!(
            "/v1/organizations/{org}/machines/{machine}/simulate-draft-policy"
        ))
        .header("content-type", "application/json");
        if let Some(key) = key {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        let request = request.body(Body::from(value.to_string())).unwrap();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            if status == StatusCode::OK {
                assert_eq!(response.headers()["cache-control"], "no-store");
            }
            let body = to_bytes(response.into_body(), 65_536).await.unwrap();
            (
                status,
                serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null),
            )
        }
    };
    for (org, machine, key, status) in [
        (ORG, MACHINE, None, StatusCode::UNAUTHORIZED),
        (ORG, MACHINE, Some(READER), StatusCode::FORBIDDEN),
        ("other", MACHINE, Some(ADMIN), StatusCode::FORBIDDEN),
        (ORG, "empty", Some(ADMIN), StatusCode::CONFLICT),
    ] {
        assert_eq!(
            call(org, machine, key, example("repo/safe/a")).await.0,
            status
        );
    }
    let allowed = call(ORG, MACHINE, Some(ADMIN), example("repo/safe/a")).await;
    assert_eq!(allowed.0, StatusCode::OK);
    assert_eq!(allowed.1["hypothetical"], true);
    assert_eq!(allowed.1["base_policy_revision"], 7);
    assert_eq!(allowed.1["decision"], "allow");
    assert_eq!(allowed.1["rule_origin"], "draft");
    let mut widened = example("repo/new");
    widened["draft"]["restrictions"] = json!([Restriction {
        scope: Scope::Organization,
        rule: rule("repo/new", Effect::Allow),
        live_approval: false,
    }]);
    let blocked = call(ORG, MACHINE, Some(ADMIN), widened).await.1;
    assert_eq!(blocked["decision"], "deny");
    assert_eq!(blocked["reason"], "outside_allow_list");
    assert_eq!(blocked["rule_origin"], "installed");
    let deny = call(ORG, MACHINE, Some(ADMIN), example("repo/denied"))
        .await
        .1;
    assert_eq!(deny["reason"], "explicit_deny");
    assert_eq!(deny["rule"]["index"], 1);
    assert_eq!(deny["rule_origin"], "installed");
    let mut live = example("repo/safe/a");
    live["example"]["groups"] = json!(["review"]);
    let guarded = call(ORG, MACHINE, Some(ADMIN), live).await.1;
    assert_eq!(guarded["decision"], "live_approval_required");
    assert_eq!(guarded["rule_origin"], "installed");
    let mut forged = example("repo/safe/a");
    forged["draft"]["machine_id"] = json!("empty");
    assert_eq!(
        call(ORG, MACHINE, Some(ADMIN), forged).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut invalid = example("repo/safe/a");
    invalid["draft"]["rules"][0]["resource"] = json!("../unsafe");
    assert_eq!(
        call(ORG, MACHINE, Some(ADMIN), invalid).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(store.audit_events(ORG, 0, 100).unwrap(), audit);
    // Installed grant is still unchanged after all examples.
    assert_eq!(
        store
            .evaluate_managed(
                ORG,
                MACHINE,
                &pilsner_enterprise::gate::ManagedRequest {
                    subject: "person",
                    groups: &BTreeSet::new(),
                    repository: None,
                    action: pilsner_enterprise::gate::Action::AgentPrompt,
                    resource: "repo/new",
                },
                100
            )
            .unwrap(),
        pilsner_enterprise::policy::Decision::Deny
    );
}

#[cfg(feature = "sso")]
#[test]
fn draft_cli_allows_a_signed_base_and_refuses_an_unenrolled_machine() {
    let tmp = tempfile::tempdir().unwrap();
    let trust = tmp.path().join("trust.json");
    let draft = tmp.path().join("draft.json");
    let db = tmp.path().join("db.sqlite");
    let now = pilsner_enterprise::http::utc_seconds();
    let public = key()
        .verifying_key()
        .to_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    std::fs::write(
        &trust,
        json!({"license_keys":{"fixture":public},"policy_keys":{"fixture":public}}).to_string(),
    )
    .unwrap();
    std::fs::write(&draft, example("repo/safe/a").to_string()).unwrap();
    let run = |machine: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_pilsner-enterprise"))
            .arg("--db")
            .arg(&db)
            .arg("--trust-file")
            .arg(&trust)
            .args(["simulate-draft-policy", ORG, machine, "--draft-file"])
            .arg(&draft)
            .output()
            .unwrap()
    };
    let store = store(&db, now, true);
    let audit = store.audit_events(ORG, 0, 100).unwrap();
    let result = run(MACHINE);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let payload: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(payload["decision"], "allow");
    assert_eq!(payload["hypothetical"], true);
    let absent = run("empty");
    assert!(!absent.status.success());
    assert!(String::from_utf8_lossy(&absent.stderr).contains("requires an enrolled machine"));
    assert_eq!(store.audit_events(ORG, 0, 100).unwrap(), audit);
}
