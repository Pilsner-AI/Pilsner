#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

const PREFIX: &[u8] = b"pilsner/update-metadata/v1\0";

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|value| format!("{value:02x}")).collect()
}

fn signed(signing: &SigningKey, metadata: &Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(metadata).unwrap();
    let signature = signing.sign(&[PREFIX, &bytes].concat());
    serde_json::to_vec(&json!({
        "payload": URL_SAFE_NO_PAD.encode(bytes),
        "signature": encode_hex(&signature.to_bytes()),
    }))
    .unwrap()
}

fn success(result: Output) -> Value {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn refusal(result: Output, explanation: &str) {
    assert!(!result.status.success(), "unexpected success");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains(explanation),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn offline_cli_verifies_discovery_rollback_and_archive_before_staging() {
    let fixture = tempfile::tempdir().unwrap();
    let file = |name| fixture.path().join(name);
    let state = file("update-state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let runtime = file("runtime-home");
    let metadata = file("channel.json");
    let trust = file("update-key.pub");
    let package = file("download.tar.gz");
    let key = SigningKey::from_bytes(&[75; 32]);
    fs::write(&trust, encode_hex(&key.verifying_key().to_bytes())).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let asset = b"disposable-archive-bytes";
    let candidate = |version, sequence, channel| {
        json!({
            "schema":1,"product":"pilsner","channel":channel,"target":"linux-x86_64",
            "version":version,"sequence":sequence,"issued_at":now-1,"expires_at":now+300,
            "archive":{
                "file":format!("pilsner-linux-x86_64-{version}-fixture.tar.gz"),
                "url":"https://updates.invalid/package.tar.gz",
                "size":asset.len(),
                "sha256":encode_hex(Sha256::digest(asset).as_slice())
            }
        })
    };
    let run = |mode, channel, package: Option<&Path>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pilsner"));
        command
            .env_remove("PILSNER_HOST")
            .env_remove("PASEO_HOST")
            .args([
                "--home",
                runtime.to_str().unwrap(),
                "--json",
                "update",
                mode,
                "--channel",
                channel,
                "--metadata",
            ])
            .arg(&metadata)
            .arg("--trust-key")
            .arg(&trust)
            .arg("--state-dir")
            .arg(&state);
        if let Some(package) = package {
            command.arg("--package").arg(package);
        }
        command.output().unwrap()
    };
    let latest = candidate("0.3.0", 11, "stable");

    fs::write(&metadata, signed(&key, &candidate("0.3.0", 11, "preview"))).unwrap();
    refusal(
        run("check", "stable", None),
        "channel or target does not match",
    );
    fs::write(
        &metadata,
        signed(&SigningKey::from_bytes(&[76; 32]), &latest),
    )
    .unwrap();
    refusal(run("check", "stable", None), "signature did not verify");
    let mut expired = latest.clone();
    expired["expires_at"] = json!(now);
    fs::write(&metadata, signed(&key, &expired)).unwrap();
    refusal(run("check", "stable", None), "metadata is not current");
    assert!(!state.join("accepted.json").exists());

    fs::write(&metadata, signed(&key, &latest)).unwrap();
    let result = success(run("check", "stable", None));
    assert_eq!(result["available"], true);
    assert_eq!(result["metadata"], latest);
    assert!(result["staged_archive"].is_null());
    let accepted = fs::read(state.join("accepted.json")).unwrap();

    for (version, sequence) in [("0.3.0", 10), ("0.2.0", 12)] {
        fs::write(
            &metadata,
            signed(&key, &candidate(version, sequence, "stable")),
        )
        .unwrap();
        refusal(run("check", "stable", None), "rolls back the checkpoint");
    }
    let mut edited = latest.clone();
    edited["archive"]["url"] = json!("https://updates.invalid/different.tar.gz");
    fs::write(&metadata, signed(&key, &edited)).unwrap();
    refusal(
        run("check", "stable", None),
        "changed at an accepted sequence",
    );
    fs::write(&metadata, signed(&key, &candidate("0.4.0", 12, "preview"))).unwrap();
    refusal(run("check", "preview", None), "belongs to another channel");
    assert_eq!(fs::read(state.join("accepted.json")).unwrap(), accepted);

    fs::write(&metadata, signed(&key, &latest)).unwrap();
    let name = latest["archive"]["file"].as_str().unwrap();
    let staged = state.join(name);
    fs::write(&package, vec![b'x'; asset.len()]).unwrap();
    refusal(
        run("stage", "stable", Some(&package)),
        "SHA-256 does not match",
    );
    assert!(!staged.exists());
    fs::write(&package, asset).unwrap();
    let link = file("package-link");
    symlink(&package, &link).unwrap();
    assert!(!run("stage", "stable", Some(&link)).status.success());
    assert!(!staged.exists());

    let result = success(run("stage", "stable", Some(&package)));
    assert_eq!(result["staged_archive"], staged.to_str().unwrap());
    assert_eq!(fs::read(&staged).unwrap(), asset);
    assert_eq!(
        fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(success(run("stage", "stable", Some(&package))), result);
    fs::write(&staged, b"local collision").unwrap();
    refusal(
        run("stage", "stable", Some(&package)),
        "was not overwritten",
    );
    assert_eq!(fs::read(&staged).unwrap(), b"local collision");
    assert!(
        !runtime.exists(),
        "update interacted with the installation runtime"
    );
}
