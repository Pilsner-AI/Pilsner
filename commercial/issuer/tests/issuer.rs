use ed25519_dalek::SigningKey;
use pilsner_enterprise::{
    http::utc_seconds,
    license::{LicenseReason, LicenseVerifier},
    policy::{Decision, PolicyVerifier},
    store::Store,
};
use std::{
    collections::BTreeMap,
    fs,
    process::{Command, Output},
};

#[test]
fn offline_issuer_caps_slots_and_delivers_verified_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let seed_path = tmp.path().join("synthetic.key");
    let test_seed = [41u8; 32];
    let seed_hex: String = test_seed.iter().map(|byte| format!("{byte:02x}")).collect();
    fs::write(&seed_path, seed_hex).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&seed_path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_pilsner-issuer"))
            .arg("--ledger")
            .arg(tmp.path().join("issuer.sqlite"))
            .arg("--key-id")
            .arg("synthetic")
            .arg("--key-file")
            .arg(&seed_path)
            .args(args)
            .output()
            .unwrap()
    };
    let signed = |out: Output| {
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let now = utc_seconds();
    let initial_exp = (now + 1800).to_string();
    let issued = signed(invoke(&[
        "issue",
        "alpha",
        "license",
        "--max-machines",
        "1",
        "--expires-at",
        &initial_exp,
    ]));
    let keys = BTreeMap::from([(
        "synthetic".into(),
        SigningKey::from_bytes(&test_seed)
            .verifying_key()
            .to_bytes(),
    )]);
    let license = LicenseVerifier::new(keys.clone()).unwrap();
    let policy = PolicyVerifier::new(keys, None).unwrap();
    let store = Store::open(tmp.path().join("manager.sqlite"), license, policy).unwrap();
    let installed = store.install_license("alpha", &issued, now).unwrap();
    assert!(installed.machine_ids.is_empty());
    let first = signed(invoke(&["activate", "alpha", "one"]));
    store
        .install_license("alpha", &first, utc_seconds())
        .unwrap();
    assert!(!invoke(&["activate", "alpha", "two"]).status.success());
    assert_eq!(signed(invoke(&["export", "alpha"])), first);

    let rules = tmp.path().join("rules.json");
    fs::write(
        &rules,
        r#"[{"subject":"user","action":"run","resource":"workspace/*","effect":"allow"}]"#,
    )
    .unwrap();
    let policy = signed(invoke(&[
        "policy",
        "alpha",
        "one",
        "--rules",
        rules.to_str().unwrap(),
    ]));
    let installed = store
        .install_policy("alpha", "one", &policy, utc_seconds())
        .unwrap();
    assert_eq!(installed.expires_at.to_string(), initial_exp);
    assert_eq!(
        store
            .evaluate(
                "alpha",
                "one",
                "user",
                "run",
                "workspace/repo",
                utc_seconds()
            )
            .unwrap(),
        Decision::Allow,
    );
    let reclaimed = signed(invoke(&["reclaim", "alpha", "one"]));
    store
        .install_license("alpha", &reclaimed, utc_seconds())
        .unwrap();
    assert_eq!(
        store
            .license_status("alpha", "one", utc_seconds())
            .unwrap()
            .reason,
        LicenseReason::MachineNotLicensed
    );
    let second = signed(invoke(&["activate", "alpha", "two"]));
    store
        .install_license("alpha", &second, utc_seconds())
        .unwrap();
    assert_eq!(
        store
            .license_status("alpha", "two", utc_seconds())
            .unwrap()
            .reason,
        LicenseReason::Active
    );
    let renewed_exp = (now + 3600).to_string();
    let renewed = signed(invoke(&["renew", "alpha", "--expires-at", &renewed_exp]));
    assert_eq!(
        store
            .install_license("alpha", &renewed, utc_seconds())
            .unwrap()
            .expires_at
            .to_string(),
        renewed_exp
    );
    let revoked = signed(invoke(&["revoke", "alpha"]));
    store
        .install_license("alpha", &revoked, utc_seconds())
        .unwrap();
    assert_eq!(
        store
            .license_status("alpha", "two", utc_seconds())
            .unwrap()
            .reason,
        LicenseReason::Revoked
    );
    assert!(!invoke(&["activate", "alpha", "one"]).status.success());
}

#[test]
fn billing_receipts_extend_early_without_changing_enrollment_and_retry_safely() {
    let tmp = tempfile::tempdir().unwrap();
    let key = SigningKey::from_bytes(&[67; 32]);
    let seed = tmp.path().join("fixture.key");
    fs::write(
        &seed,
        key.to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&seed, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let verify = LicenseVerifier::new(BTreeMap::from([(
        "fixture".into(),
        key.verifying_key().to_bytes(),
    )]))
    .unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_pilsner-issuer"))
            .arg("--ledger")
            .arg(tmp.path().join("ledger.sqlite"))
            .arg("--key-id")
            .arg("fixture")
            .arg("--key-file")
            .arg(&seed)
            .args(args)
            .output()
            .unwrap()
    };
    let now = utc_seconds();
    let receipt_path = tmp.path().join("receipt.json");
    let apply = |invoice: &str, end: i64, quantity: u32| {
        fs::write(&receipt_path, serde_json::json!({"invoice_id":invoice,"organization":"fleet","license_id":"license_fleet",
            "paid_at":now,"expires_at":end,"quantity":quantity}).to_string()).unwrap();
        invoke(&["apply-receipt", receipt_path.to_str().unwrap()])
    };
    let verified = |output: &Output| {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        verify
            .verify(std::str::from_utf8(&output.stdout).unwrap().trim())
            .unwrap()
    };
    let first = apply("in_initial", now + 3600, 2);
    assert_eq!(verified(&first).revision, 1);
    assert_eq!(apply("in_initial", now + 3600, 2).stdout, first.stdout);
    assert!(!apply("in_initial", now + 3600, 3).status.success());
    assert!(invoke(&["activate", "fleet", "machine"]).status.success());
    let renewal = apply("in_renewal", now + 7200, 1);
    let terms = verified(&renewal);
    assert_eq!(terms.expires_at, now + 7200);
    assert_eq!(terms.revision, 3);
    assert_eq!(terms.max_machines, 1);
    assert!(terms.machine_ids.contains("machine"));
    assert!(!apply("in_old", now + 1800, 4).status.success());
    assert_eq!(apply("in_renewal", now + 7200, 1).stdout, renewal.stdout);
}
