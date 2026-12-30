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

#[test]
fn failed_cursor_upgrade_rolls_back_schema_creation_and_preserves_legacy_data() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("enterprise.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    // An unsupported legacy shape fails only after creating the new schema.
    conn.execute_batch(
        "CREATE TABLE audit_checkpoints(organization_id TEXT, sink TEXT, old_sequence INTEGER);
         INSERT INTO audit_checkpoints VALUES ('alpha','fixture',37);",
    )
    .unwrap();
    let (license, policy) = verifiers();
    assert!(Store::open(&path, license, policy).is_err());
    assert_eq!(
        conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name!='audit_checkpoints' AND name NOT LIKE 'sqlite_%'", [], |r| r.get::<_, i64>(0)).unwrap(),
        0
    );
    conn.execute_batch("ALTER TABLE audit_checkpoints RENAME COLUMN old_sequence TO sequence;")
        .unwrap();
    let _db = store(&path);
    assert_eq!(
        conn.query_row(
            "SELECT sequence FROM audit_offsets WHERE organization_id='alpha' AND sink='fixture'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        37
    );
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
fn warm_license_cache_observes_other_connections_and_signed_expiry() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("license.sqlite");
    let management = store(&path);
    let machine = store(&path);
    management
        .install_license("alpha", &envelope(Domain::License, &terms()), 100)
        .unwrap();
    assert_eq!(
        machine.license_status("alpha", "one", 199).unwrap().reason,
        LicenseReason::Active
    );
    assert_eq!(
        machine.license_status("alpha", "one", 200).unwrap().reason,
        LicenseReason::Expired
    );
    let mut replacement = terms();
    replacement.revision = 2;
    replacement.machine_ids = BTreeSet::from(["two".into()]);
    management
        .install_license("alpha", &envelope(Domain::License, &replacement), 101)
        .unwrap();
    assert_eq!(
        machine.license_status("alpha", "one", 102).unwrap().reason,
        LicenseReason::MachineNotLicensed
    );
    assert_eq!(
        machine.license_status("alpha", "two", 102).unwrap().reason,
        LicenseReason::Active
    );
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute(
            "UPDATE licenses SET signed='invalid' WHERE organization_id='alpha'",
            [],
        )
        .unwrap();
    assert_eq!(
        machine.license_status("alpha", "two", 102).unwrap().reason,
        LicenseReason::Invalid
    );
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
            &base16ct::lower::encode_string(&Sha256::digest(token)),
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
    use pilsner_enterprise::{
        gate::{Access, Action, Gate, ManagedRequest, PolicyReason, Restriction, Scope},
        simulation::SimulationRequest,
    };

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
    let audit_before = db.audit_events("alpha", 0, 100).unwrap();
    for (action, resource, now, reason, index) in [
        (
            Action::AgentPrompt,
            "repo/agent",
            100,
            PolicyReason::MatchingGrants,
            Some(6),
        ),
        (
            Action::AgentPrompt,
            "repo/secret",
            100,
            PolicyReason::ExplicitDeny,
            Some(1),
        ),
        (
            Action::AgentPrompt,
            "repo/elsewhere",
            100,
            PolicyReason::OutsideAllowList,
            Some(3),
        ),
        (
            Action::AgentPrompt,
            "repo/live",
            100,
            PolicyReason::RuleApproval,
            Some(3),
        ),
        (
            Action::PermissionGrant,
            "repo/agent",
            100,
            PolicyReason::IntrinsicApproval,
            Some(0),
        ),
        (
            Action::AgentPrompt,
            "repo/agent",
            150,
            PolicyReason::LeaseExpired,
            None,
        ),
    ] {
        let report = db
            .simulate_policy(
                "alpha",
                "one",
                &SimulationRequest {
                    subject: "member".into(),
                    groups: groups.clone(),
                    repository: Some("repo".into()),
                    action,
                    resource: resource.into(),
                },
                now,
            )
            .unwrap();
        assert_eq!(report.policy_revision, Some(1));
        assert_eq!(report.evaluation.reason, reason);
        assert_eq!(report.evaluation.rule.map(|rule| rule.index), index);
    }
    assert_eq!(db.audit_events("alpha", 0, 100).unwrap(), audit_before);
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

fn install_wildcard_policy(db: &Store, revision: u64, now: i64) {
    let mut policy = lease();
    policy.revision = revision;
    policy.rules = vec![
        Rule {
            subject: "*".into(),
            action: "*".into(),
            resource: "repo/*".into(),
            effect: Effect::Allow,
        },
        Rule {
            subject: "*".into(),
            action: "*".into(),
            resource: "repo/denied".into(),
            effect: Effect::Deny,
        },
    ];
    db.install_policy("alpha", "one", &envelope(Domain::PolicyLease, &policy), now)
        .unwrap();
}

#[test]
fn administrator_approval_is_one_use_and_does_not_replace_current_policy() {
    use pilsner_enterprise::{
        approval::ApprovalRequest,
        gate::{Access, Action, Gate, ManagedRequest},
    };
    let tmp = tempfile::tempdir().unwrap();
    let db = store(&tmp.path().join("approval.sqlite"));
    db.install_license("alpha", &envelope(Domain::License, &terms()), 100)
        .unwrap();
    install_wildcard_policy(&db, 1, 100);
    let groups = BTreeSet::new();
    let gate = Gate::new(&db, "alpha", "one");
    let mint = |resource: &str, duration| {
        db.mint_approval(
            "alpha",
            "one",
            &ApprovalRequest {
                subject: "member".into(),
                repository: Some("selected".into()),
                action: Action::PermissionGrant,
                resource: resource.into(),
            },
            duration,
            100,
        )
        .unwrap()
    };
    let request = |repository, resource| ManagedRequest {
        subject: "member",
        groups: &groups,
        repository,
        action: Action::PermissionGrant,
        resource,
    };
    let good = mint("repo/selected", 20);
    assert_eq!(good.expires_at, 120);
    let preview = db
        .simulate_policy(
            "alpha",
            "one",
            &pilsner_enterprise::simulation::SimulationRequest {
                subject: "member".into(),
                groups: BTreeSet::new(),
                repository: Some("selected".into()),
                action: Action::PermissionGrant,
                resource: "repo/selected".into(),
            },
            105,
        )
        .unwrap();
    assert_eq!(preview.evaluation.decision, Decision::LiveApprovalRequired);
    assert_eq!(
        gate.managed_with_approval(
            105,
            &request(Some("foreign"), "repo/selected"),
            Some(&good.token)
        ),
        Access::LiveApprovalRequired
    );
    assert_eq!(
        gate.managed_with_approval(
            105,
            &request(Some("selected"), "repo/selected"),
            Some(&good.token)
        ),
        Access::AllowManaged
    );
    assert_eq!(
        gate.managed_with_approval(
            105,
            &request(Some("selected"), "repo/selected"),
            Some(&good.token)
        ),
        Access::LiveApprovalRequired
    );
    let denied = mint("repo/denied", 20);
    assert_eq!(
        gate.managed_with_approval(
            105,
            &request(Some("selected"), "repo/denied"),
            Some(&denied.token)
        ),
        Access::DenyManaged
    );
    let expired = mint("repo/selected", 5);
    assert_eq!(
        gate.managed_with_approval(
            105,
            &request(Some("selected"), "repo/selected"),
            Some(&expired.token)
        ),
        Access::LiveApprovalRequired
    );
    let invalidated = mint("repo/selected", 20);
    install_wildcard_policy(&db, 2, 105);
    assert_eq!(
        gate.managed_with_approval(
            106,
            &request(Some("selected"), "repo/selected"),
            Some(&invalidated.token)
        ),
        Access::LiveApprovalRequired
    );
    let audit = serde_json::to_string(&db.audit_events("alpha", 0, 100).unwrap()).unwrap();
    assert!(audit.contains("approved_live"));
    assert!(!audit.contains(&good.token) && !audit.contains("repo/selected"));
}

#[tokio::test]
async fn simulation_http_is_scoped_and_has_no_audit_side_effect() {
    use serde_json::{Value, json};
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(store(&directory.path().join("sim.sqlite")));
    store
        .install_license("alpha", &envelope(Domain::License, &terms()), 100)
        .unwrap();
    install_wildcard_policy(&store, 1, 100);
    let initial = store.audit_events("alpha", 0, 100).unwrap();
    let reader = "synthetic-simulator-reader-key-123456789";
    let provisioner = "synthetic-simulator-provisioner-key-12345";
    let credential = |role, key: &str| {
        ScopedCredential::new(
            "alpha".into(),
            role,
            &base16ct::lower::encode_string(&Sha256::digest(key)),
        )
        .unwrap()
    };
    let router = Management::with_clock(
        store.clone(),
        vec![
            credential(Role::Reader, reader),
            credential(Role::Provisioner, provisioner),
        ],
        || 105,
    )
    .unwrap()
    .router();
    let request = |org: &str, key: Option<&str>, data: &Value| {
        let mut request = Request::post(format!(
            "/v1/organizations/{org}/machines/one/simulate-policy"
        ))
        .header("content-type", "application/json");
        if let Some(key) = key {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        request.body(Body::from(data.to_string())).unwrap()
    };
    let example =
        json!({"subject":"member", "action":"permission_grant", "resource":"repo/selected"});
    for (org, key, expected) in [
        ("alpha", None, StatusCode::UNAUTHORIZED),
        ("beta", Some(reader), StatusCode::FORBIDDEN),
        ("alpha", Some(provisioner), StatusCode::FORBIDDEN),
    ] {
        assert_eq!(
            router
                .clone()
                .oneshot(request(org, key, &example))
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    let mut forbidden_token = example.clone();
    forbidden_token["approval"] = json!("must-not-consume");
    assert_eq!(
        router
            .clone()
            .oneshot(request("alpha", Some(reader), &forbidden_token))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response = router
        .oneshot(request("alpha", Some(reader), &example))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 12 * 1024).await.unwrap()).unwrap();
    assert_eq!(body["decision"], "live_approval_required");
    assert_eq!(body["reason"], "intrinsic_approval");
    assert_eq!(body["policy_revision"], 1);
    assert_eq!(body["rule"]["source"], "rules");
    assert_eq!(store.audit_events("alpha", 0, 100).unwrap(), initial);
}

#[cfg(feature = "sso")]
#[test]
fn simulation_cli_opens_the_existing_database_read_only() {
    use serde_json::{Value, json};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("simulation.sqlite");
    let missing = directory.path().join("missing.sqlite");
    let trust = directory.path().join("trust.json");
    let example = directory.path().join("example.json");
    let key = signer()
        .verifying_key()
        .to_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    std::fs::write(
        &trust,
        json!({"license_keys":{"synthetic":key},"policy_keys":{"synthetic":key}}).to_string(),
    )
    .unwrap();
    std::fs::write(
        &example,
        json!({"subject":"member","action":"permission_grant","resource":"repo/selected"})
            .to_string(),
    )
    .unwrap();
    let run = |path: &Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_pilsner-enterprise"))
            .arg("--db")
            .arg(path)
            .arg("--trust-file")
            .arg(&trust)
            .args(["simulate-policy", "alpha", "one", "--example-file"])
            .arg(&example)
            .output()
            .unwrap()
    };
    assert!(!run(&missing).status.success());
    assert!(!missing.exists());
    let db = store(&path);
    let now = pilsner_enterprise::http::utc_seconds();
    let mut license = terms();
    license.not_before = now - 1;
    license.expires_at = now + 300;
    db.install_license("alpha", &envelope(Domain::License, &license), now)
        .unwrap();
    let mut policy = lease();
    policy.issued_at = now;
    policy.expires_at = now + 120;
    policy.rules[0].action = "*".into();
    db.install_policy("alpha", "one", &envelope(Domain::PolicyLease, &policy), now)
        .unwrap();
    let initial = db.audit_events("alpha", 0, 100).unwrap();
    let report = run(&path);
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(report["decision"], "live_approval_required");
    assert_eq!(report["reason"], "intrinsic_approval");
    assert_eq!(db.audit_events("alpha", 0, 100).unwrap(), initial);
}

#[cfg(feature = "managed-hooks")]
#[test]
fn signed_hook_needs_current_policy_and_cannot_import_or_exceed_sandbox_limits() {
    use pilsner_enterprise::{
        approval::ApprovalRequest,
        gate::{Action, Gate, ManagedRequest},
        hooks::{HookEvent, HookManifest, HookOutcome, HookRuntime, HookTrust, module_sha256},
    };
    let tmp = tempfile::tempdir().unwrap();
    let db = store(&tmp.path().join("hooks.sqlite"));
    db.install_license("alpha", &envelope(Domain::License, &terms()), 100)
        .unwrap();
    install_wildcard_policy(&db, 1, 100);
    let runtime = HookRuntime::new().unwrap();
    let trust = HookTrust::new(BTreeMap::from([(
        "synthetic".into(),
        signer().verifying_key().to_bytes(),
    )]))
    .unwrap();
    let groups = BTreeSet::new();
    let gate = Gate::new(&db, "alpha", "one");
    let package = |id: &str, wat: &str| {
        let wasm = wat::parse_str(wat).unwrap();
        let manifest = HookManifest {
            schema: 1,
            organization_id: "alpha".into(),
            repository_id: "selected".into(),
            hook_id: id.into(),
            revision: 1,
            module_sha256: module_sha256(&wasm),
            events: BTreeSet::from([HookEvent::WorktreeSetup]),
        };
        let signed = envelope(Domain::ManagedHook, &manifest);
        (signed, wasm, manifest.resource())
    };
    fn request<'a>(
        groups: &'a BTreeSet<String>,
        action: Action,
        resource: &'a str,
    ) -> ManagedRequest<'a> {
        ManagedRequest {
            action,
            resource,
            subject: "member",
            groups,
            repository: Some("selected"),
        }
    }
    let approve = |resource: &str| {
        db.mint_approval(
            "alpha",
            "one",
            &ApprovalRequest {
                subject: "member".into(),
                repository: Some("selected".into()),
                action: Action::HookInstall,
                resource: resource.into(),
            },
            30,
            100,
        )
        .unwrap()
    };
    let (signed, wasm, resource) = package(
        "ok",
        r#"(module (func (export "pilsner_hook") (param i32) (result i32) local.get 0 i32.const 2 i32.ne))"#,
    );
    let install = request(&groups, Action::HookInstall, &resource);
    assert!(matches!(
        gate.install_hook(
            pilsner_enterprise::hooks::HookContext {
                runtime: &runtime,
                trust: &trust
            },
            &install,
            &signed,
            &wasm,
            "",
            100
        ),
        Err(StoreError::PolicyDenied)
    ));
    let mut altered = wasm.clone();
    altered.push(0);
    assert!(matches!(
        gate.install_hook(
            pilsner_enterprise::hooks::HookContext {
                runtime: &runtime,
                trust: &trust
            },
            &install,
            &signed,
            &altered,
            &approve(&resource).token,
            100
        ),
        Err(StoreError::InvalidHook)
    ));
    gate.install_hook(
        pilsner_enterprise::hooks::HookContext {
            runtime: &runtime,
            trust: &trust,
        },
        &install,
        &signed,
        &wasm,
        &approve(&resource).token,
        100,
    )
    .unwrap();
    let run = request(&groups, Action::HookExecute, &resource);
    assert_eq!(
        gate.run_hook(
            pilsner_enterprise::hooks::HookContext {
                runtime: &runtime,
                trust: &trust
            },
            &run,
            "ok",
            HookEvent::WorktreeSetup,
            None,
            149
        )
        .unwrap(),
        HookOutcome::Passed
    );
    assert!(matches!(
        gate.run_hook(
            pilsner_enterprise::hooks::HookContext {
                runtime: &runtime,
                trust: &trust
            },
            &run,
            "ok",
            HookEvent::BeforeAgentTurn,
            None,
            100
        ),
        Err(StoreError::WrongScope)
    ));
    assert!(matches!(
        gate.run_hook(
            pilsner_enterprise::hooks::HookContext {
                runtime: &runtime,
                trust: &trust
            },
            &run,
            "ok",
            HookEvent::WorktreeSetup,
            None,
            150
        ),
        Err(StoreError::PolicyDenied)
    ));
    for (id, wat) in [
        (
            "loop",
            r#"(module (func (export "pilsner_hook") (param i32) (result i32) (loop br 0) i32.const 0))"#,
        ),
        (
            "memory",
            r#"(module (memory 1) (func (export "pilsner_hook") (param i32) (result i32) i32.const 100 memory.grow drop i32.const 0))"#,
        ),
    ] {
        let (signed, wasm, resource) = package(id, wat);
        gate.install_hook(
            pilsner_enterprise::hooks::HookContext {
                runtime: &runtime,
                trust: &trust,
            },
            &request(&groups, Action::HookInstall, &resource),
            &signed,
            &wasm,
            &approve(&resource).token,
            100,
        )
        .unwrap();
        assert!(matches!(
            gate.run_hook(
                pilsner_enterprise::hooks::HookContext {
                    runtime: &runtime,
                    trust: &trust
                },
                &request(&groups, Action::HookExecute, &resource),
                id,
                HookEvent::WorktreeSetup,
                None,
                100
            ),
            Err(StoreError::InvalidHook)
        ));
    }
    let (signed, wasm, resource) = package(
        "imported",
        r#"(module (import "wasi_snapshot_preview1" "fd_write" (func)) (func (export "pilsner_hook") (param i32) (result i32) i32.const 0))"#,
    );
    assert!(matches!(
        gate.install_hook(
            pilsner_enterprise::hooks::HookContext {
                runtime: &runtime,
                trust: &trust
            },
            &request(&groups, Action::HookInstall, &resource),
            &signed,
            &wasm,
            &approve(&resource).token,
            100
        ),
        Err(StoreError::InvalidHook)
    ));
    let audit = db.audit_events("alpha", 0, 100).unwrap();
    assert!(audit.iter().any(|entry| entry.kind == "hook_passed"));
    assert_eq!(
        audit
            .iter()
            .filter(|entry| entry.kind == "hook_trapped")
            .count(),
        2
    );
}

#[test]
fn organization_audit_policy_scrubs_identifiers_and_expires_records_without_losing_cursor() {
    use pilsner_enterprise::{
        audit_policy::AuditPolicy,
        gate::{Action, Gate, ManagedRequest},
    };
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("audit.sqlite");
    let db = store(&path);
    db.install_license("alpha", &envelope(Domain::License, &terms()), 100)
        .unwrap();
    install_wildcard_policy(&db, 1, 100);
    let groups = BTreeSet::new();
    let request = ManagedRequest {
        subject: "private-member",
        repository: Some("selected"),
        groups: &groups,
        action: Action::AgentPrompt,
        resource: "repo/private-value",
    };
    let gate = Gate::new(&db, "alpha", "one");
    gate.managed(101, &request);
    assert!(
        db.audit_events("alpha", 0, 100)
            .unwrap()
            .iter()
            .any(|event| event.machine_id.as_deref() == Some("one"))
    );
    db.set_audit_policy(
        "alpha",
        AuditPolicy {
            retention_days: 1,
            redact_identifiers: true,
            pseudonymous_context: true,
        },
        102,
    )
    .unwrap();
    gate.managed(103, &request);
    gate.managed(104, &request);
    let before = db.audit_events("alpha", 0, 100).unwrap();
    assert!(
        before
            .iter()
            .all(|event| event.machine_id.is_none() && event.object_id.is_none())
    );
    assert!(before[before.len() - 2].subject_fingerprint.is_some());
    assert_eq!(
        before[before.len() - 2].subject_fingerprint,
        before[before.len() - 1].subject_fingerprint
    );
    let wire = serde_json::to_string(&before).unwrap();
    assert!(!wire.contains("private-member") && !wire.contains("private-value"));
    let last = before.last().unwrap().sequence;
    drop(db);
    // Upgrade a cursor with the previous foreign-key schema to exercise pruning.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE audit_checkpoints (organization_id TEXT NOT NULL, sink TEXT NOT NULL,
                      sequence INTEGER NOT NULL REFERENCES audit(sequence), PRIMARY KEY (organization_id,sink)) STRICT;").unwrap();
    conn.execute(
        "INSERT INTO audit_checkpoints VALUES ('alpha','fixture',?1)",
        [last],
    )
    .unwrap();
    drop(conn);
    let db = store(&path);
    let redacted = db
        .set_audit_policy(
            "alpha",
            AuditPolicy {
                retention_days: 1,
                redact_identifiers: true,
                pseudonymous_context: false,
            },
            105,
        )
        .unwrap();
    assert!(!redacted.pseudonymous_context);
    assert!(
        db.audit_events("alpha", 0, 100)
            .unwrap()
            .iter()
            .all(|event| event.subject_fingerprint.is_none())
    );
    assert!(db.prune_audit("alpha", 100 + 86_400 * 2).unwrap() > 0);
    assert!(db.audit_events("alpha", 0, 100).unwrap().is_empty());
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT sequence FROM audit_offsets WHERE organization_id='alpha' AND sink='fixture'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        last
    );
}
