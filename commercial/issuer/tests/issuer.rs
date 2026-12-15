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
