use super::*;

const BOOTSTRAP: &str = "synthetic-auth-bootstrap-for-tests";

fn exercise(open: impl Fn() -> Store) {
    let store = open();
    let org = format!("org-{}", Uuid::new_v4().simple());
    store.create_org(&org, "Fixture").unwrap();
    let parent = || {
        store
            .issue_key(&org, vec!["cli:authorize".into(), "projects:read".into()])
            .unwrap()
    };
    let authorizer = parent();
    let make = |user: &str| Decision {
        user_code: user.to_lowercase().replace('-', " "),
        organization_id: org.clone(),
        decision: "approve".into(),
        scopes: vec!["projects:read".into()],
    };
    let t = 100_000;
    let challenge = store.start_cli_login("peer", t).unwrap();
    let first = store.poll_cli_login(&challenge.device, t + 2000).unwrap();
    assert_eq!(first["status"], "slow_down");
    assert_eq!(first["interval"], 10);
    let peer = open();
    assert_eq!(
        peer.poll_cli_login(&challenge.device, t + 12_000).unwrap()["status"],
        "pending"
    );
    let mut invalid = make(&challenge.user);
    invalid.scopes.push("cli:authorize".into());
    assert!(matches!(
        store.decide_cli_login(&authorizer.token, invalid, t + 12_000),
        Err(Fault::Forbidden)
    ));
    assert!(matches!(
        store.decide_cli_login(BOOTSTRAP, make(&challenge.user), t + 12_000),
        Err(Fault::Unauthorized)
    ));
    assert_eq!(
        store
            .decide_cli_login(&authorizer.token, make(&challenge.user), t + 12_001)
            .unwrap(),
        "approved"
    );
    assert!(matches!(
        peer.decide_cli_login(&authorizer.token, make(&challenge.user), t + 12_002),
        Err(Fault::NotFound)
    ));
    // Two connections race to collect the same approval. Only one gets a credential.
    let results = std::thread::scope(|threads| {
        let a = threads.spawn(|| store.poll_cli_login(&challenge.device, t + 22_000).unwrap());
        let b = threads.spawn(|| peer.poll_cli_login(&challenge.device, t + 22_000).unwrap());
        [a.join().unwrap(), b.join().unwrap()]
    });
    let issued = results
        .iter()
        .find(|r| r["status"] == "authorized")
        .unwrap();
    let used = results.iter().find(|r| r["status"] == "disclosed").unwrap();
    assert!(used.get("credential").is_none());
    let key = issued["credential"].as_str().unwrap();
    assert_eq!(open().public_org(key, PublicScope::Projects).unwrap(), org);
    assert!(matches!(
        peer.public_org(key, PublicScope::Install),
        Err(Fault::Forbidden)
    ));
    assert!(matches!(
        store.decide_cli_login(key, make(&challenge.user), t + 23_000),
        Err(Fault::Forbidden)
    ));
    let pending = store.start_cli_login("peer", t + 25_000).unwrap();
    store
        .decide_cli_login(&authorizer.token, make(&pending.user), t + 26_000)
        .unwrap();
    peer.revoke_key(&org, &authorizer.id).unwrap();
    assert!(matches!(
        open().public_org(key, PublicScope::Projects),
        Err(Fault::Unauthorized)
    ));
    assert_eq!(
        store.poll_cli_login(&pending.device, t + 35_000).unwrap()["status"],
        "denied"
    );

    let other = parent();
    let expiring = store.start_cli_login("client", t).unwrap();
    assert!(matches!(
        peer.decide_cli_login(&other.token, make(&expiring.user), expiring.expires),
        Err(Fault::NotFound)
    ));
    assert_eq!(
        store
            .poll_cli_login(&expiring.device, expiring.expires)
            .unwrap()["status"],
        "expired"
    );
    for _ in 0..5 {
        store.start_cli_login("busy", t).unwrap();
    }
    assert!(matches!(
        peer.start_cli_login("busy", t),
        Err(Fault::RateLimit)
    ));
    assert!(store.start_cli_login("busy", t + LIFETIME).is_ok());
}

#[test]
fn sqlite_login_is_single_use_and_revocable() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("auth.db");
    exercise(|| Store::open(&db, BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_login_is_single_use_and_revocable() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}
