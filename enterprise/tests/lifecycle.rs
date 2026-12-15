use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    http::{Management, Role, ScopedCredential},
    license::{Edition, LicenseReason, LicenseTerms, LicenseVerifier},
    policy::{DEFAULT_MAX_LEASE_SECONDS, Decision, Effect, PolicyLease, PolicyVerifier, Rule},
    signed_envelope, signing_message,
    store::{Store, StoreError},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};
use tower::ServiceExt;

fn signer() -> SigningKey {
    SigningKey::from_bytes(&[55; 32])
}

fn envelope(domain: Domain, body: &impl Serialize) -> String {
    let body = serde_json::to_vec(body).unwrap();
    let sig = signer().sign(&signing_message(domain, "synthetic", &body).unwrap());
    signed_envelope("synthetic", &body, &sig.to_bytes()).unwrap()
}

fn verifiers() -> (LicenseVerifier, PolicyVerifier) {
    let keys = BTreeMap::from([("synthetic".to_string(), signer().verifying_key().to_bytes())]);
    (
        LicenseVerifier::new(keys.clone()).unwrap(),
        PolicyVerifier::new(keys, None).unwrap(),
    )
}

fn store(path: &Path) -> Store {
    let (license, policy) = verifiers();
    Store::open(path, license, policy).unwrap()
}

fn terms() -> LicenseTerms {
    LicenseTerms {
        schema: 1,
        license_id: "license".into(),
        organization_id: "alpha".into(),
        revision: 1,
        not_before: 100,
        expires_at: 200,
        max_machines: 1,
        machine_ids: BTreeSet::from(["one".into()]),
        revoked: false,
    }
}

fn lease() -> PolicyLease {
    PolicyLease {
        schema: 1,
        organization_id: "alpha".into(),
        machine_id: "one".into(),
        license_id: "license".into(),
        license_revision: 1,
        revision: 1,
        issued_at: 100,
        expires_at: 150,
        rules: vec![
            Rule {
                subject: "member".into(),
                action: "run".into(),
                resource: "repo/*".into(),
                effect: Effect::Allow,
            },
            Rule {
                subject: "*".into(),
                action: "run".into(),
                resource: "repo/secret".into(),
                effect: Effect::Deny,
            },
        ],
        restrictions: Vec::new(),
    }
}

#[test]
fn license_signature_time_organization_and_slot_are_all_required() {
    let (v, _) = verifiers();
    let signed = envelope(Domain::License, &terms());
    let status = |org, machine, t| v.status(Some(&signed), org, machine, t);
    assert_eq!(
        status("alpha", "one", 99).reason,
        LicenseReason::NotYetValid
    );
    assert_eq!(status("alpha", "one", 100).edition, Edition::Enterprise);
    assert_eq!(status("alpha", "one", 199).edition, Edition::Enterprise);
    assert_eq!(status("alpha", "one", 200).reason, LicenseReason::Expired);
    assert_eq!(
        status("beta", "one", 100).reason,
        LicenseReason::WrongOrganization
    );
    assert_eq!(
        status("alpha", "two", 100).reason,
        LicenseReason::MachineNotLicensed
    );
    assert_eq!(
        v.status(None, "alpha", "one", 100).reason,
        LicenseReason::Missing
    );
    let wrong_domain = envelope(Domain::PolicyLease, &terms());
    assert_eq!(
        v.status(Some(&wrong_domain), "alpha", "one", 100).reason,
        LicenseReason::Invalid
    );
    let mut tampered: serde_json::Value = serde_json::from_str(&signed).unwrap();
    tampered["payload"] = serde_json::json!("eyJub3QiOiJzaWduZWQifQ");
    assert_eq!(
        v.status(Some(&tampered.to_string()), "alpha", "one", 100)
            .reason,
        LicenseReason::Invalid
    );
    let mut overbooked = terms();
    overbooked.machine_ids.insert("two".into());
    assert!(v.verify(&envelope(Domain::License, &overbooked)).is_err());
}

#[test]
fn renewals_reassignment_and_revocation_survive_restart_and_prevent_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("license.sqlite");
    let original = envelope(Domain::License, &terms());
    let mut newer = terms();
    newer.machine_ids = BTreeSet::from(["two".into()]);
    newer.revision = 2;
    newer.expires_at = 400;
    {
        let db = store(&path);
        assert!(matches!(
            db.install_license("beta", &original, 100),
            Err(StoreError::WrongScope)
        ));
        db.install_license("alpha", &original, 100).unwrap();
        db.install_license("alpha", &envelope(Domain::License, &newer), 200)
            .unwrap();
        db.install_license("alpha", &envelope(Domain::License, &newer), 200)
            .unwrap();
    }
    let db = store(&path);
    assert_eq!(
        db.license_status("alpha", "one", 201).unwrap().reason,
        LicenseReason::MachineNotLicensed
    );
    assert_eq!(
        db.license_status("alpha", "two", 399).unwrap().edition,
        Edition::Enterprise
    );
    assert_eq!(
        db.license_status("alpha", "two", 400).unwrap().edition,
        Edition::Community
    );
    assert!(matches!(
        db.install_license("alpha", &original, 201),
        Err(StoreError::RevisionConflict)
    ));
    let mut conflict = newer.clone();
    conflict.expires_at += 1;
    assert!(matches!(
        db.install_license("alpha", &envelope(Domain::License, &conflict), 201),
        Err(StoreError::RevisionConflict)
    ));
    let mut revoked = newer;
    revoked.revision = 3;
    revoked.revoked = true;
    revoked.machine_ids.clear();
    db.install_license("alpha", &envelope(Domain::License, &revoked), 202)
        .unwrap();
    assert_eq!(
        db.license_status("alpha", "two", 202).unwrap().reason,
        LicenseReason::Revoked
    );
    revoked.revision = 4;
    revoked.revoked = false;
    revoked.machine_ids.insert("two".into());
    assert!(matches!(
        db.install_license("alpha", &envelope(Domain::License, &revoked), 203),
        Err(StoreError::Revoked)
    ));
    let first = db.audit_events("alpha", 0, 1).unwrap();
    let events = db.audit_events("alpha", first[0].sequence, 100).unwrap();
    assert_eq!(
        events
            .iter()
            .map(|item| item.kind.as_str())
            .collect::<Vec<_>>(),
        [
            "machine_slot_removed",
            "license_installed",
            "machine_slot_removed",
            "license_revoked"
        ]
    );
    assert!(db.audit_events("beta", 0, 100).unwrap().is_empty());
}

#[test]
fn lease_requires_matching_grant_and_expires_without_grace() {
    let tmp = tempfile::tempdir().unwrap();
    let db = store(&tmp.path().join("policy.sqlite"));
    db.install_license("alpha", &envelope(Domain::License, &terms()), 100)
        .unwrap();
    let mut active = lease();
    active.expires_at = 201;
    assert!(matches!(
        db.install_policy("alpha", "one", &envelope(Domain::PolicyLease, &active), 100),
        Err(StoreError::LeaseOutOfBounds)
    ));
    active.expires_at = active.issued_at + DEFAULT_MAX_LEASE_SECONDS + 1;
    assert!(matches!(
        db.install_policy("alpha", "one", &envelope(Domain::PolicyLease, &active), 100),
        Err(StoreError::Signature(_))
    ));
    db.install_policy(
        "alpha",
        "one",
        &envelope(Domain::PolicyLease, &lease()),
        100,
    )
    .unwrap();
    let eval = |subject, resource, now| {
        db.evaluate("alpha", "one", subject, "run", resource, now)
            .unwrap()
    };
    assert_eq!(eval("member", "repo/build", 149), Decision::Allow);
    assert_eq!(eval("member", "repo/secret", 149), Decision::Deny);
    assert_eq!(eval("member", "repo", 149), Decision::Deny);
    assert_eq!(eval("member", "repo/../secret", 149), Decision::Deny);
    assert_eq!(eval("other", "repo/build", 149), Decision::Deny);
    assert_eq!(
        eval("member", "repo/build", 150),
        Decision::LeaseUnavailable
    );
    assert_eq!(eval("member", "repo/build", 200), Decision::Community);
    let mut renewal = terms();
    renewal.revision += 1;
    renewal.expires_at += 200;
    db.install_license("alpha", &envelope(Domain::License, &renewal), 120)
        .unwrap();
    assert_eq!(
        eval("member", "repo/build", 121),
        Decision::LeaseUnavailable
    );
    assert!(matches!(
        db.install_policy(
            "alpha",
            "one",
            &envelope(Domain::PolicyLease, &lease()),
            121
        ),
        Err(StoreError::LeaseOutOfBounds)
    ));
}

#[tokio::test]
async fn management_authentication_and_policy_are_organization_scoped() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Arc::new(store(&tmp.path().join("http.sqlite")));
    let admin = "synthetictestschoosetokensofthirtytwoormorecharacters";
    let reader = "asyntheticreadonlytokenadmincannotreuseorelevate";
    let credential = |role, token: &str| {
        ScopedCredential::new(
            "alpha".into(),
            role,
            &format!("{:x}", Sha256::digest(token)),
        )
        .unwrap()
    };
    let app = Management::with_clock(
        db,
        vec![
            credential(Role::Administrator, admin),
            credential(Role::Reader, reader),
        ],
        || 100,
    )
    .unwrap()
    .router();
    let fetch = |method: &'static str,
                 org: &'static str,
                 suffix: &'static str,
                 token: &'static str,
                 value: serde_json::Value| {
        let request = Request::builder()
            .method(method)
            .uri(format!("/v1/organizations/{org}/{suffix}"))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(value.to_string()))
            .unwrap();
        app.clone().oneshot(request)
    };
    let body = serde_json::json!({ "signed": envelope(Domain::License, &terms()) });
    assert_eq!(
        fetch("PUT", "alpha", "license", reader, body.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fetch("PUT", "beta", "license", admin, body.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fetch("PUT", "alpha", "license", "incorrect", body.clone())
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fetch("PUT", "alpha", "license", admin, body)
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let response = fetch(
        "GET",
        "alpha",
        "machines/one/license",
        reader,
        serde_json::Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(json["edition"], "enterprise");
    let response = fetch(
        "GET",
        "alpha",
        "audit?limit=1",
        reader,
        serde_json::Value::Null,
    )
    .await
    .unwrap();
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(json[0]["kind"], "license_installed");
    assert!(json[0].get("signed").is_none());
}

#[test]
fn machine_enrollment_is_one_time_bound_to_key_and_removed_with_slot() {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use pilsner_enterprise::enrollment::{EnrollmentProof, enrollment_message};

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("machines.sqlite");
    let db = store(&path);
    db.install_license("alpha", &envelope(Domain::License, &terms()), 100)
        .unwrap();
    assert!(matches!(
        db.mint_enrollment("alpha", "two", 10, 100),
        Err(StoreError::EnterpriseInactive)
    ));
    let proof = |token: String| {
        let key = SigningKey::from_bytes(&[33; 32]);
        let public = key.verifying_key().to_bytes();
        let message = enrollment_message("alpha", "one", &token, &public).unwrap();
        EnrollmentProof {
            token,
            public_key: public.iter().map(|b| format!("{b:02x}")).collect(),
            signature: URL_SAFE_NO_PAD.encode(key.sign(&message).to_bytes()),
        }
    };
    let expired = proof(db.mint_enrollment("alpha", "one", 10, 100).unwrap());
    assert!(matches!(
        db.complete_enrollment("alpha", "one", &expired, 110),
        Err(StoreError::InvalidEnrollment)
    ));
    let superseded = proof(db.mint_enrollment("alpha", "one", 10, 110).unwrap());
    let current = proof(db.mint_enrollment("alpha", "one", 40, 110).unwrap());
    assert!(matches!(
        db.complete_enrollment("alpha", "one", &superseded, 111),
        Err(StoreError::InvalidEnrollment)
    ));
    assert!(matches!(
        db.complete_enrollment("alpha", "two", &current, 111),
        Err(StoreError::InvalidEnrollment)
    ));
    let mut altered = current.clone();
    altered.signature = URL_SAFE_NO_PAD.encode([0u8; 64]);
    assert!(matches!(
        db.complete_enrollment("alpha", "one", &altered, 111),
        Err(StoreError::InvalidEnrollment)
    ));
    let identity = db
        .complete_enrollment("alpha", "one", &current, 111)
        .unwrap();
    assert_eq!(identity.public_key, current.public_key);
    assert!(matches!(
        db.complete_enrollment("alpha", "one", &current, 112),
        Err(StoreError::InvalidEnrollment)
    ));
    assert!(matches!(
        db.mint_enrollment("alpha", "one", 20, 112),
        Err(StoreError::MachineAlreadyEnrolled)
    ));
    drop(db);
    let db = store(&path);
    assert_eq!(
        db.machine_identity("alpha", "one", 113).unwrap(),
        Some(identity)
    );
    let mut removed = terms();
    removed.revision = 2;
    removed.machine_ids.clear();
    db.install_license("alpha", &envelope(Domain::License, &removed), 114)
        .unwrap();
    let mut reactivated = terms();
    reactivated.revision = 3;
    db.install_license("alpha", &envelope(Domain::License, &reactivated), 115)
        .unwrap();
    assert_eq!(db.machine_identity("alpha", "one", 116).unwrap(), None);
    assert!(db.mint_enrollment("alpha", "one", 10, 116).is_ok());
}

#[test]
fn layered_policy_restricts_in_order_and_cannot_approve_sensitive_actions_offline() {
    use pilsner_enterprise::gate::{Access, Action, Gate, ManagedRequest, Restriction, Scope};

    let tmp = tempfile::tempdir().unwrap();
    let db = store(&tmp.path().join("gate.sqlite"));
    let groups = BTreeSet::from(["developers".into(), "audited".into()]);
    let request = |action, resource| ManagedRequest {
        subject: "member",
        groups: &groups,
        repository: Some("repo"),
        action,
        resource,
    };
    let gate = Gate::new(&db, "alpha", "one");
    assert_eq!(
        gate.managed(100, &request(Action::AgentPrompt, "repo/agent")),
        Access::UseCommunityAuthorization
    );
    db.install_license("alpha", &envelope(Domain::License, &terms()), 100)
        .unwrap();
    assert_eq!(
        gate.managed(100, &request(Action::AgentPrompt, "repo/agent")),
        Access::DenyManaged
    );
    let rule = |scope, action: &str, resource: &str, effect, live_approval| Restriction {
        scope,
        live_approval,
        rule: Rule {
            subject: "*".into(),
            action: action.into(),
            resource: resource.into(),
            effect,
        },
    };
    let mut signed = lease();
    signed.rules.clear();
    signed.restrictions = vec![
        rule(Scope::Organization, "*", "repo/*", Effect::Allow, false),
        rule(
            Scope::Organization,
            "agent_prompt",
            "repo/secret",
            Effect::Deny,
            false,
        ),
        rule(
            Scope::Group("developers".into()),
            "agent_prompt",
            "repo/*",
            Effect::Allow,
            false,
        ),
        rule(
            Scope::Group("audited".into()),
            "agent_prompt",
            "repo/live",
            Effect::Allow,
            true,
        ),
        rule(
            Scope::Group("audited".into()),
            "agent_prompt",
            "repo/agent",
            Effect::Allow,
            false,
        ),
        rule(
            Scope::Repository("repo".into()),
            "agent_prompt",
            "repo/stopped",
            Effect::Deny,
            false,
        ),
        rule(
            Scope::Machine("one".into()),
            "agent_prompt",
            "repo/*",
            Effect::Allow,
            false,
        ),
    ];
    db.install_policy("alpha", "one", &envelope(Domain::PolicyLease, &signed), 100)
        .unwrap();
    assert_eq!(
        gate.managed(100, &request(Action::AgentPrompt, "repo/agent")),
        Access::AllowManaged
    );
    assert_eq!(
        gate.managed(100, &request(Action::AgentPrompt, "repo/secret")),
        Access::DenyManaged
    );
    assert_eq!(
        gate.managed(100, &request(Action::AgentPrompt, "repo/stopped")),
        Access::DenyManaged
    );
    assert_eq!(
        gate.managed(100, &request(Action::AgentPrompt, "repo/elsewhere")),
        Access::DenyManaged
    );
    assert_eq!(
        gate.managed(100, &request(Action::AgentPrompt, "repo/live")),
        Access::LiveApprovalRequired
    );
    assert_eq!(
        gate.managed(100, &request(Action::PermissionGrant, "repo/agent")),
        Access::LiveApprovalRequired
    );
    assert_eq!(
        gate.managed(100, &request(Action::HookInstall, "repo/private-hook")),
        Access::LiveApprovalRequired
    );
    assert_eq!(
        gate.managed(100, &request(Action::HookExecute, "repo/private-hook")),
        Access::AllowManaged
    );
    assert_eq!(
        gate.managed(149, &request(Action::AgentPrompt, "repo/agent")),
        Access::AllowManaged
    );
    assert_eq!(
        gate.managed(150, &request(Action::AgentPrompt, "repo/agent")),
        Access::DenyManaged
    );
    assert_eq!(
        gate.managed(200, &request(Action::AgentPrompt, "repo/agent")),
        Access::UseCommunityAuthorization
    );
    let events = db.audit_events("alpha", 0, 100).unwrap();
    assert!(events.iter().any(|event| {
        event.action.as_deref() == Some("hook_install")
            && event.decision.as_deref() == Some("live_approval_required")
    }));
    assert!(events.iter().any(|event| {
        event.action.as_deref() == Some("hook_execute")
            && event.decision.as_deref() == Some("allow")
    }));
    assert_eq!(events.last().unwrap().at, 150);
    let exported = serde_json::to_string(&events).unwrap();
    for secret in ["private-hook", "member", "developers", "repo/"] {
        assert!(!exported.contains(secret));
    }
}
