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

const SERVER: &str = r#"
import http.server
from pathlib import Path
import ssl
import time

body = b"synthetic-https-archive"

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        assert not self.headers.get('Authorization')
        assert not self.headers.get('Proxy-Authorization')
        assert not self.headers.get('Cookie')
        assert not self.headers.get('Range')
        if self.path == '/redirect':
            self.send_response(302)
            self.send_header('Location', '/redirect-target')
            self.end_headers()
            return
        if self.path == '/redirect-target':
            Path('redirect-hit').touch()
        if self.path in ('/race', '/expiry'):
            name = self.path[1:]
            Path(name + '-seen').touch()
            deadline = time.monotonic() + 12
            while not Path(name + '-proceed').exists() and time.monotonic() < deadline:
                time.sleep(0.01)
        data = body
        if self.path == '/metadata':
            data = Path('published.json').read_bytes()
        if self.path == '/digest':
            data = b'x' * len(body)
        if self.path == '/short':
            data = body[:-1]
        if self.path == '/excess':
            data = body + b'x'
        self.send_response(200)
        if self.path != '/excess':
            self.send_header('Content-Length', str(len(body) if self.path == '/short' else len(data)))
        if self.path != '/metadata':
            assert self.headers['Accept-Encoding'] == 'identity'
        self.end_headers()
        self.wfile.write(data)

with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain('leaf.pem', 'leaf.key')
    server.socket = context.wrap_socket(server.socket, server_side=True)
    print(server.server_port, flush=True)
    server.serve_forever()
"#;

struct HttpsFixture(std::process::Child);

impl Drop for HttpsFixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_https(path: &Path) -> (HttpsFixture, String) {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };
    let ssl = |args: &[&str]| {
        let result = Command::new("openssl")
            .current_dir(path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    ssl(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=Pilsner disposable update CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
    ]);
    ssl(&[
        "req",
        "-new",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-subj",
        "/CN=Pilsner disposable update server",
        "-keyout",
        "leaf.key",
        "-out",
        "leaf.csr",
    ]);
    fs::write(path.join("leaf.ext"), "subjectAltName=IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n").unwrap();
    ssl(&[
        "x509",
        "-req",
        "-in",
        "leaf.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-days",
        "1",
        "-extfile",
        "leaf.ext",
        "-out",
        "leaf.pem",
    ]);
    let mut server = HttpsFixture(
        Command::new("python3")
            .current_dir(path)
            .args(["-u", "-c", SERVER])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut port = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    let port = port.trim().parse::<u16>().unwrap();
    (server, format!("https://127.0.0.1:{port}"))
}

#[test]
fn https_cli_rejects_transport_failures_and_rechecks_before_finalization() {
    use std::{
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };

    let fixture = tempfile::tempdir().unwrap();
    let file = |name| fixture.path().join(name);
    let state = file("state");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let (_server, origin) = start_https(fixture.path());
    let runtime = file("runtime-home");
    let trust = file("update.pub");
    let ca = file("ca.pem");
    let published = file("published.json");
    let key = SigningKey::from_bytes(&[77; 32]);
    fs::write(&trust, encode_hex(&key.verifying_key().to_bytes())).unwrap();
    let utc = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let bytes = b"synthetic-https-archive";
    let authorize = |sequence: u64, url: String, deadline: u64| {
        let version = format!("0.2.{sequence}");
        let name = format!("pilsner-linux-x86_64-{version}-fixture.tar.gz");
        let receipt = json!({
            "schema":1,"product":"pilsner","channel":"stable","target":"linux-x86_64",
            "version":version,"sequence":sequence,"issued_at":utc()-1,"expires_at":deadline,
            "archive":{"file":name,"url":url,"size":bytes.len(),
                "sha256":encode_hex(Sha256::digest(bytes).as_slice())}
        });
        fs::write(&published, signed(&key, &receipt)).unwrap();
        state.join(name)
    };
    let command = |mode: &str, use_ca: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pilsner"));
        command
            .env_remove("PILSNER_HOST")
            .env_remove("PASEO_HOST")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .arg("--home")
            .arg(&runtime)
            .args(["--json", "update", mode, "--metadata-url"])
            .arg(format!("{origin}/metadata"))
            .arg("--trust-key")
            .arg(&trust)
            .arg("--state-dir")
            .arg(&state);
        if use_ca {
            command.arg("--tls-ca-file").arg(&ca);
        }
        command
    };
    let wait_for = |name| {
        let start = Instant::now();
        while !file(name).exists() {
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "fixture did not reach {name}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    let url = |path| format!("{origin}/{path}");
    let run = |mode, use_ca| command(mode, use_ca).output().unwrap();
    let staged = authorize(1, url("normal"), utc() + 300);
    refusal(run("download", false), "Metadata request failed");
    assert!(!staged.exists() && !state.join("accepted.json").exists());
    assert_eq!(
        success(run("download", true))["staged_archive"],
        staged.to_str().unwrap()
    );
    assert_eq!(fs::read(&staged).unwrap(), bytes);
    assert_eq!(
        fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
        0o600
    );

    for (index, endpoint, reason) in [
        (2, "redirect", "HTTP 200 without a redirect"),
        (3, "digest", "SHA-256 does not match"),
        (4, "short", "response was interrupted"),
        (5, "excess", "size does not match"),
    ] {
        let path = authorize(index, url(endpoint), utc() + 300);
        refusal(run("download", true), reason);
        assert!(!path.exists());
    }
    assert!(!file("redirect-hit").exists());
    let credentials = origin.replace("https://", "https://account:fixture@");
    let path = authorize(6, format!("{credentials}/normal"), utc() + 300);
    refusal(run("download", true), "Invalid update archive metadata");
    assert!(!path.exists());

    let old = authorize(7, url("race"), utc() + 300);
    let racing = command("download", true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("race-seen");
    authorize(8, url("normal"), utc() + 300);
    success(run("check", true));
    fs::write(file("race-proceed"), []).unwrap();
    refusal(
        racing.wait_with_output().unwrap(),
        "checkpoint changed during staging",
    );
    assert!(!old.exists());

    let expires = utc() + 5;
    let expiring = authorize(9, url("expiry"), expires);
    let pending = command("download", true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("expiry-seen");
    while utc() < expires {
        thread::sleep(Duration::from_millis(25));
    }
    fs::write(file("expiry-proceed"), []).unwrap();
    refusal(
        pending.wait_with_output().unwrap(),
        "Update metadata is not current",
    );
    assert!(!expiring.exists() && !runtime.exists());

    let names: Vec<_> = fs::read_dir(&state)
        .unwrap()
        .map(|item| item.unwrap().file_name())
        .collect();
    assert_eq!(
        names.len(),
        3,
        "a failure left a staging file behind: {names:?}"
    );
}
