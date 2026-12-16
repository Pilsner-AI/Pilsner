use super::*;

const BOOTSTRAP: &str = "synthetic-enrollment-bootstrap";

fn exercise(open: impl Fn() -> Store) {
    let store = open();
    let org = format!("org-{}", Uuid::new_v4().simple());
    store.create_org(&org, "Fixture").unwrap();
    let issuer = store
        .issue_key(&org, vec!["daemons:enroll".into()])
        .unwrap();
    let time = 1_000;
    let issue = || store.issue_enrollment(&issuer.token, || time).unwrap();
    let (secret, expires) = issue();
    assert_eq!(expires, time + 600_000);
    let peer = open();
    let (key, owner): (String, String) = peer
        .lock()
        .unwrap()
        .query_row("SELECT verifier,issuer FROM worker_enrollments", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(key, verifier(&secret));
    assert_eq!(owner, issuer.id);
    let redeem = |db: &Store, name: &str, at: i64| {
        db.redeem_enrollment(&secret, name, BTreeSet::new(), || at)
    };
    assert!(matches!(
        redeem(&store, "late", expires),
        Err(Fault::Unauthorized)
    ));
    let attempts = std::thread::scope(|scope| {
        let a = scope.spawn(|| redeem(&store, "first", expires - 1));
        let b = scope.spawn(|| redeem(&peer, "second", expires - 1));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(attempts.iter().filter(|v| v.is_ok()).count(), 1);
    assert_eq!(
        attempts
            .iter()
            .filter(|v| matches!(v, Err(Fault::Unauthorized)))
            .count(),
        1
    );
    assert!(matches!(
        redeem(&open(), "third", time),
        Err(Fault::Unauthorized)
    ));
    let (conflict, _) = issue();
    let existing = if attempts[0].is_ok() {
        "first"
    } else {
        "second"
    };
    let retry = |name| store.redeem_enrollment(&conflict, name, BTreeSet::new(), || time);
    assert!(matches!(retry(existing), Err(Fault::Conflict(_))));
    let recovered = retry("corrected").unwrap();
    assert!(
        open()
            .claim(&recovered.id, &recovered.token, time)
            .unwrap()
            .is_none()
    );
    let (revoked, _) = issue();
    peer.revoke_key(&org, &issuer.id).unwrap();
    assert!(matches!(
        store.redeem_enrollment(&revoked, "fourth", BTreeSet::new(), || time),
        Err(Fault::Unauthorized)
    ));
}

#[test]
fn sqlite_enrollment() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("hub.db");
    exercise(|| Store::open(&path, BOOTSTRAP).unwrap());
}

#[test]
#[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
fn postgres_enrollment() {
    let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
    exercise(|| Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
}

#[test]
fn pending_limit_releases_on_expiry() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Store::open(&tmp.path().join("hub.db"), BOOTSTRAP).unwrap();
    for org in ["one", "two"] {
        db.create_org(org, "Test").unwrap();
        let key = db.issue_key(org, vec!["daemons:enroll".into()]).unwrap();
        let issue = |time| db.issue_enrollment(&key.token, || time);
        for _ in 0..MAX_PENDING {
            issue(10).unwrap();
        }
        assert!(matches!(issue(11), Err(Fault::RateLimit)));
        assert!(issue(10 + LIFETIME).is_ok());
    }
}
