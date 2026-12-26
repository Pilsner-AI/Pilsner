use ed25519_dalek::SigningKey;
use pilsner_billing::{Db, Receipt, Subscription};
use pilsner_enterprise::{
    http::utc_seconds, license::LicenseVerifier, policy::PolicyVerifier, store::Store,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output, Stdio},
};

fn content(run: Output) -> Vec<u8> {
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    run.stdout
}

fn private_file(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
#[ignore = "requires the locally built issuer binary in PILSNER_TEST_ISSUER_BINARY"]
fn paid_outbox_recovers_lost_reply_and_redelivers_verified_license() {
    let fixture = tempfile::tempdir().unwrap();
    let path = |name| fixture.path().join(name);
    let issuer_binary =
        std::env::var_os("PILSNER_TEST_ISSUER_BINARY").expect("set the issuer binary path");
    let billing_db = path("billing.sqlite");
    let issuer_db = path("issuer.sqlite");
    let handoff_key = path("handoff.key");
    let issuer_key = path("issuer.key");
    let trust_file = path("trust.json");
    let request_a = path("a.json");
    let request_b = path("b.json");
    let reply_a = path("a-reply.json");
    let reply_b = path("b-reply.json");
    let corrupted = path("corrupted.json");
    let key = SigningKey::from_bytes(&[37; 32]);
    let public = key.verifying_key().to_bytes();
    let hex = |bytes: &[u8]| {
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    private_file(&issuer_key, hex(&key.to_bytes()));
    private_file(&handoff_key, hex(&[39; 32]));
    fs::write(&trust_file, json!({"fixture": hex(&public)}).to_string()).unwrap();
    let billing = |action: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pilsner-billing"));
        command.arg("--db").arg(&billing_db).arg(action);
        command
    };
    let issuer = |request: &Path| {
        let mut command = Command::new(&issuer_binary);
        command
            .arg("--ledger")
            .arg(&issuer_db)
            .args(["--key-id", "fixture", "--key-file"])
            .arg(&issuer_key)
            .arg("fulfill")
            .arg(request)
            .arg("--handoff-key-file")
            .arg(&handoff_key);
        command
    };
    let pending = || {
        serde_json::from_slice::<Vec<Receipt>>(&content(
            billing("pending-fulfillment").output().unwrap(),
        ))
        .unwrap()
    };
    let export_request = || {
        content(
            billing("export-fulfillment")
                .args(["fleet", "--handoff-key-file"])
                .arg(&handoff_key)
                .output()
                .unwrap(),
        )
    };
    let import = |reply: &Path| {
        billing("import-fulfillment")
            .arg(reply)
            .arg("--handoff-key-file")
            .arg(&handoff_key)
            .arg("--trust-file")
            .arg(&trust_file)
            .output()
            .unwrap()
    };
    let now = utc_seconds();
    let initial = Receipt {
        invoice_id: "in_initial".into(),
        organization: "fleet".into(),
        license_id: "license_fleet".into(),
        paid_at: now - 30,
        expires_at: now + 3_600,
        quantity: 1,
    };
    let renewal = Receipt {
        invoice_id: "in_renewal".into(),
        expires_at: now + 7_200,
        quantity: 2,
        ..initial.clone()
    };
    let subscription = Subscription {
        customer: "cus_fixture".into(),
        subscription: "sub_fixture".into(),
        item: "si_fixture".into(),
    };
    let db = Db::open(&billing_db).unwrap();
    db.create_account("fleet").unwrap();
    assert!(pending().is_empty());
    let attempt = db
        .checkout_attempt("fleet", pilsner_billing::Interval::Monthly, 1, now)
        .unwrap();
    let evidence = pilsner_billing::InvoiceEvidence {
        attempt: &attempt.reference,
        period_start: now - 30,
        recurring: true,
        replacement_session: None,
    };
    db.record(&initial, &subscription, evidence).unwrap();
    assert_eq!(pending(), std::slice::from_ref(&initial));
    let data = export_request();
    fs::write(&request_a, &data).unwrap();
    assert_eq!(data, export_request());
    let mut bad: Value = serde_json::from_slice(&data).unwrap();
    bad["receipt"]["quantity"] = json!(200);
    fs::write(&corrupted, bad.to_string()).unwrap();
    assert!(!issuer(&corrupted).output().unwrap().status.success());

    // First issuance commits, but the transfer loses all reply bytes.
    assert!(
        issuer(&request_a)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(pending(), std::slice::from_ref(&initial));
    let a = content(issuer(&request_a).output().unwrap());
    assert_eq!(a, content(issuer(&request_a).output().unwrap()));
    fs::write(&reply_a, a).unwrap();

    db.record(
        &renewal,
        &subscription,
        pilsner_billing::InvoiceEvidence {
            attempt: &attempt.reference,
            period_start: initial.expires_at,
            recurring: true,
            replacement_session: None,
        },
    )
    .unwrap();
    drop(db);
    let status: Value = serde_json::from_slice(&content(import(&reply_a))).unwrap();
    assert_eq!(
        status,
        json!({"invoice_id":"in_initial","published":false,"duplicate":false})
    );
    assert_eq!(pending(), [renewal]);
    fs::write(&request_b, export_request()).unwrap();
    let b = content(issuer(&request_b).output().unwrap());
    fs::write(&reply_b, &b).unwrap();
    let mut bad: Value = serde_json::from_slice(&b).unwrap();
    bad["receipt"]["invoice_id"] = json!("in_initial");
    fs::write(&corrupted, bad.to_string()).unwrap();
    assert!(!import(&corrupted).status.success());
    assert!(!pending().is_empty());
    let status: Value = serde_json::from_slice(&content(import(&reply_b))).unwrap();
    assert_eq!(
        status,
        json!({"invoice_id":"in_renewal","published":true,"duplicate":false})
    );
    let status: Value = serde_json::from_slice(&content(import(&reply_b))).unwrap();
    assert_eq!(
        status,
        json!({"invoice_id":"in_renewal","published":true,"duplicate":true})
    );
    assert!(pending().is_empty());
    let delivered = content(billing("export-license").arg("fleet").output().unwrap());
    let store = Store::open(
        path("management.sqlite"),
        LicenseVerifier::new(BTreeMap::from([("fixture".into(), public)])).unwrap(),
        PolicyVerifier::new(BTreeMap::from([("policy-fixture".into(), public)]), None).unwrap(),
    )
    .unwrap();
    let terms = store
        .install_license(
            "fleet",
            std::str::from_utf8(&delivered).unwrap().trim(),
            now,
        )
        .unwrap();
    assert_eq!(terms.revision, 2);
    assert_eq!(terms.max_machines, 2);
    assert_eq!(terms.expires_at, now + 7_200);
    assert_eq!(
        delivered,
        content(billing("export-license").arg("fleet").output().unwrap())
    );
    assert!(
        store
            .install_license(
                "other",
                std::str::from_utf8(&delivered).unwrap().trim(),
                now
            )
            .is_err()
    );
}
