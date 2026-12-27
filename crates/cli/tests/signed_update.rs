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
    let file = |name: &str| fixture.path().join(name);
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
    let run_in = |state: &Path, mode, channel, package: Option<&Path>| {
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
            .arg(state);
        if let Some(package) = package {
            command.arg("--package").arg(package);
        }
        command.output().unwrap()
    };
    let run = |mode, channel, package: Option<&Path>| run_in(&state, mode, channel, package);
    let beta = file("beta-state");
    fs::create_dir(&beta).unwrap();
    fs::set_permissions(&beta, fs::Permissions::from_mode(0o700)).unwrap();
    let check = |version, sequence, channel| {
        fs::write(
            &metadata,
            signed(&key, &candidate(version, sequence, channel)),
        )
        .unwrap();
        run_in(&beta, "check", channel, None)
    };
    refusal(check("0.3.0-beta.1", 1, "stable"), "Invalid update version");
    for invalid in [
        "0.3.0-beta.0",
        "0.3.0-beta.01",
        "0.3.0-rc.1",
        "0.3.0-beta.1.2",
    ] {
        refusal(check(invalid, 1, "beta"), "Invalid update version");
    }
    assert!(!beta.join("accepted.json").exists());
    for (sequence, version) in [(1, "0.3.0-beta.2"), (2, "0.3.0-beta.10")] {
        assert_eq!(success(check(version, sequence, "beta"))["available"], true);
    }
    refusal(
        check("0.3.0-beta.9", 3, "beta"),
        "rolls back the checkpoint",
    );
    success(check("0.3.0", 3, "beta"));
    refusal(
        check("0.3.0-beta.11", 4, "beta"),
        "rolls back the checkpoint",
    );
    success(check("0.3.1-beta.1", 4, "beta"));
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
    let file = |name: &str| fixture.path().join(name);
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

#[test]
fn install_and_rollback_only_use_verified_immutable_generations() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    use tar::{Builder, EntryType, Header};

    enum Fault {
        None,
        Path,
        Link,
        Size,
        Padding,
    }
    let encode = |payload: &[u8], fault: Fault| {
        let mut tar = Builder::new(Vec::new());
        let names = [
            "pilsner",
            "pilsner-terminal-worker",
            "pilsner-mcp",
            "pilsner-automation",
            "pilsner-hub",
            "pilsner-hub-connector",
            "pilsner-relay",
            "README.md",
            "LICENSE",
            "LICENSE-APACHE",
            "NOTICE",
        ];
        for (index, name) in names.into_iter().enumerate() {
            let mut header = Header::new_ustar();
            header.set_path(name).unwrap();
            header.set_mode(if index < 7 { 0o755 } else { 0o644 });
            header.set_size(payload.len() as u64);
            if index == 0 {
                match fault {
                    Fault::Path => {
                        header.as_ustar_mut().unwrap().name[..10].copy_from_slice(b"../pilsner");
                    }
                    Fault::Link => {
                        header.set_entry_type(EntryType::Symlink);
                        header.set_link_name("../fixture").unwrap();
                    }
                    Fault::Size => header.set_size(600 * 1024 * 1024),
                    Fault::None | Fault::Padding => {}
                }
            }
            header.set_cksum();
            tar.append(&header, payload).unwrap();
        }
        let mut body = tar.into_inner().unwrap();
        if matches!(fault, Fault::Padding) {
            body.resize(body.len() + 25 * 1024, 0);
        }
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&body).unwrap();
        gzip.finish().unwrap()
    };
    let fixture = tempfile::tempdir().unwrap();
    let file = |name: &str| fixture.path().join(name);
    let state = file("state");
    let root = file("installation");
    let unrelated = file("unrelated");
    for path in [&state, &root, &unrelated] {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(unrelated.join("existing"), b"untouched").unwrap();
    let runtime = file("runtime");
    let metadata = file("release.json");
    let trust = file("update.pub");
    let wrong_trust = file("wrong.pub");
    let package = file("download.tar.gz");
    let key = SigningKey::from_bytes(&[78; 32]);
    fs::write(&trust, encode_hex(&key.verifying_key().to_bytes())).unwrap();
    fs::write(
        &wrong_trust,
        encode_hex(&SigningKey::from_bytes(&[79; 32]).verifying_key().to_bytes()),
    )
    .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let publish =
        |sequence, bytes: &[u8]| {
            let version = format!("0.3.{sequence}");
            let name = format!("pilsner-linux-x86_64-{version}-fixture.tar.gz");
            fs::write(&package, bytes).unwrap();
            fs::write(&metadata,signed(&key,&json!({
            "schema":1,"product":"pilsner","channel":"stable","target":"linux-x86_64",
            "version":version,"sequence":sequence,"issued_at":now-1,"expires_at":now+300,
            "archive":{"file":name,"url":"https://updates.invalid/fixture.tar.gz",
                "size":bytes.len(),"sha256":encode_hex(Sha256::digest(bytes).as_slice())}
        }))).unwrap();
            state.join(name)
        };
    let command = |operation| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pilsner"));
        cmd.env_remove("PILSNER_HOST")
            .env_remove("PASEO_HOST")
            .arg("--home")
            .arg(&runtime)
            .args(["--json", "update", operation]);
        cmd
    };
    let run = |op, install_root: &Path| {
        let mut cmd = command(op);
        cmd.arg("--trust-key")
            .arg(&trust)
            .arg("--metadata")
            .arg(&metadata)
            .arg("--state-dir")
            .arg(&state);
        if op == "stage" {
            cmd.arg("--package").arg(&package);
        } else {
            cmd.arg("--install-root").arg(install_root);
        }
        cmd.output().unwrap()
    };
    let rollback = |key: &Path| {
        command("rollback")
            .arg("--install-root")
            .arg(&root)
            .arg("--trust-key")
            .arg(key)
            .output()
            .unwrap()
    };
    publish(1, &encode(b"first release", Fault::None));
    success(run("stage", &root));
    refusal(run("install", &unrelated), "Install root must be empty");
    assert_eq!(fs::read_dir(&unrelated).unwrap().count(), 1);
    let first = success(run("install", &root));
    assert_eq!(first["active_version"], "0.3.1");
    assert!(first["previous"].is_null());
    let first_path = Path::new(first["active"].as_str().unwrap());
    assert_eq!(
        fs::read(first_path.join("pilsner")).unwrap(),
        b"first release"
    );
    assert_eq!(
        fs::metadata(first_path.join("pilsner"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o555
    );
    assert_eq!(success(run("install", &root)), first);

    let current = root.join("installation.json");
    let before = fs::read(&current).unwrap();
    for (sequence, fault, reason) in [
        (2, Fault::Path, "unexpected path"),
        (3, Fault::Link, "regular USTAR files"),
        (4, Fault::Size, "exceeds its size limit"),
        (5, Fault::Padding, "invalid or excessive trailing data"),
    ] {
        publish(sequence, &encode(b"should never activate", fault));
        success(run("stage", &root));
        refusal(run("install", &root), reason);
        assert_eq!(fs::read(&current).unwrap(), before);
    }
    let staged = publish(6, &encode(b"second release", Fault::None));
    success(run("stage", &root));
    let good = fs::read(&staged).unwrap();
    fs::write(&staged, vec![0; good.len()]).unwrap();
    refusal(run("install", &root), "SHA-256 does not match");
    assert_eq!(fs::read(&current).unwrap(), before);
    fs::write(&staged, &good).unwrap();
    let second = success(run("install", &root));
    assert_eq!(second["active_version"], "0.3.6");
    assert_eq!(second["previous"], first["active"]);

    refusal(rollback(&wrong_trust), "signature did not verify");
    let second_pointer = fs::read(&current).unwrap();
    let binary = first_path.join("pilsner");
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&binary, b"edited release").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o555)).unwrap();
    refusal(rollback(&trust), "Installed file changed");
    assert_eq!(fs::read(&current).unwrap(), second_pointer);
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&binary, b"first release").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o555)).unwrap();
    let checkpoint = fs::read(state.join("accepted.json")).unwrap();
    let rolled = success(rollback(&trust));
    assert_eq!(rolled["active_version"], "0.3.1");
    assert_eq!(rolled["previous"], second["active"]);
    refusal(rollback(&trust), "Previous version is not older");
    assert_eq!(fs::read(state.join("accepted.json")).unwrap(), checkpoint);
    assert!(!runtime.exists() && !file("pilsner").exists());
    // Restore directory write bits only to allow TempDir cleanup on an unprivileged test host.
    for info in [first, second] {
        fs::set_permissions(
            Path::new(info["active"].as_str().unwrap()),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
}

#[test]
#[ignore = "requires the seven reviewed release binaries and the coordinator packager"]
fn release_archive_rehearsal_runs_verified_binaries_after_install_and_rollback() {
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };

    const PACK: &str = r#"
import pathlib, runpy, sys
script, binary_dir, project, output, epoch = sys.argv[1:]
script = pathlib.Path(script).resolve()
sys.path.insert(0, str(script.parent))
packager = runpy.run_path(str(script))
assert len(packager['REQUIRED']) == 7 and len(packager['LEGAL']) == 4
inputs = [pathlib.Path(binary_dir) / name for name in packager['REQUIRED']]
inputs += [pathlib.Path(project) / name for name in packager['LEGAL']]
packager['package_files'](pathlib.Path(output), inputs, int(epoch))
"#;
    const ARTIFACTS: [&str; 11] = [
        "pilsner",
        "pilsner-terminal-worker",
        "pilsner-mcp",
        "pilsner-automation",
        "pilsner-hub",
        "pilsner-hub-connector",
        "pilsner-relay",
        "README.md",
        "LICENSE",
        "LICENSE-APACHE",
        "NOTICE",
    ];

    let release = std::env::var_os("PILSNER_TEST_UPDATE_RELEASE_DIR").expect("release directory");
    let packager = std::env::var_os("PILSNER_TEST_UPDATE_PACKAGER").expect("coordinator packager");
    let project = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let file = |name: &str| fixture.path().join(name);
    let root = file("installation");
    let state = file("update-state");
    let never_runtime = file("runtime-home");
    for path in [&root, &state] {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let trust = file("update.pub");
    let signing = SigningKey::from_bytes(&[83; 32]);
    fs::write(&trust, encode_hex(&signing.verifying_key().to_bytes())).unwrap();

    let updater = |op| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pilsner"));
        cmd.env_remove("PILSNER_HOST")
            .env_remove("PASEO_HOST")
            .arg("--home")
            .arg(&never_runtime)
            .args(["--json", "update", op])
            .arg("--trust-key")
            .arg(&trust);
        cmd
    };
    let status = || {
        success(
            updater("status")
                .arg("--install-root")
                .arg(&root)
                .output()
                .unwrap(),
        )
    };
    let perform_install = |index| {
        let version = format!("0.90.{index}");
        let name = format!("pilsner-linux-x86_64-{version}-fixture.tar.gz");
        let package = file(&name);
        let output = Command::new("python3")
            .args(["-B", "-c", PACK])
            .arg(&packager)
            .arg(&release)
            .arg(&project)
            .arg(&package)
            .arg(format!("{}", 1_800_000_000 + index))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut input = fs::File::open(&package).unwrap();
        let mut sha = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = input.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            sha.update(&buffer[..count]);
        }
        let metadata = file(&format!("release-{index}.json"));
        fs::write(&metadata,signed(&signing,&json!({
            "schema":1,"product":"pilsner","channel":"stable","target":"linux-x86_64",
            "version":version,"sequence":index,"issued_at":now-1,"expires_at":now+300,
            "archive":{"file":name,"url":"https://updates.invalid/fixture.tar.gz",
                "size":input.metadata().unwrap().len(),"sha256":encode_hex(sha.finalize().as_slice())}
        }))).unwrap();
        let from = |op| {
            let mut cmd = updater(op);
            cmd.arg("--metadata")
                .arg(&metadata)
                .arg("--state-dir")
                .arg(&state);
            cmd
        };
        success(
            from("stage")
                .arg("--package")
                .arg(&package)
                .output()
                .unwrap(),
        );
        let installed = success(
            from("install")
                .arg("--install-root")
                .arg(&root)
                .output()
                .unwrap(),
        );
        assert_eq!(installed["active_version"], version);
        assert_eq!(installed, status());
        installed
    };

    struct Worker(std::process::Child);
    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn frame(stream: &mut UnixStream, value: Value) -> Value {
        let payload = serde_json::to_vec(&value).unwrap();
        stream
            .write_all(&(payload.len() as u32).to_be_bytes())
            .unwrap();
        stream.write_all(&payload).unwrap();
        let mut length = [0; 4];
        stream.read_exact(&mut length).unwrap();
        let length = u32::from_be_bytes(length);
        assert!(length < 64 * 1024);
        let mut bytes = vec![0; length as usize];
        stream.read_exact(&mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
    let smoke = |selection: &Value, label: &str| {
        let home = file(label);
        fs::create_dir(&home).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        let active = Path::new(selection["active"].as_str().unwrap());
        for member in ARTIFACTS {
            assert!(active.join(member).is_file());
        }
        let cli = Path::new(selection["active_cli"].as_str().unwrap());
        assert_eq!(cli, active.join("pilsner"));
        let info = Command::new(cli)
            .env_clear()
            .env("HOME", &home)
            .current_dir(&home)
            .arg("--version")
            .output()
            .unwrap();
        assert!(info.status.success() && info.stdout.starts_with(b"pilsner "));
        let record = home.join("worker.json");
        let worker_path = Path::new(selection["active_terminal_worker"].as_str().unwrap());
        assert_eq!(worker_path, active.join("pilsner-terminal-worker"));
        let mut child = Worker(
            Command::new(worker_path)
                .env_clear()
                .env("HOME", &home)
                .current_dir(&home)
                .arg("--record")
                .arg(&record)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        let descriptor: Value = loop {
            if let Ok(data) = fs::read(&record)
                && let Ok(record) = serde_json::from_slice(&data)
            {
                break record;
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "installed worker exited"
            );
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "installed worker did not register"
            );
            thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(descriptor["pid"], child.0.id());
        let socket = Path::new(descriptor["endpoint"].as_str().unwrap());
        assert_eq!(socket.parent().unwrap(), home);
        let mut stream = UnixStream::connect(socket).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        assert_eq!(
            frame(
                &mut stream,
                json!({"version":descriptor["version"],"token":descriptor["token"]})
            )["type"],
            "authenticated"
        );
        let listed = frame(&mut stream, json!({"type":"list"}));
        assert_eq!(listed, json!({"type":"listed","terminals":[]}));
        drop(stream);
        assert!(
            Command::new("kill")
                .args(["-TERM", &child.0.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        let stopped = Instant::now();
        loop {
            if let Some(result) = child.0.try_wait().unwrap() {
                assert!(result.success());
                break;
            }
            assert!(
                stopped.elapsed() < Duration::from_secs(5),
                "worker shutdown timed out"
            );
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!socket.exists());
        eprintln!(
            "verified selection {}: installed CLI and authenticated terminal worker passed",
            selection["active_version"]
        );
    };

    let first = perform_install(1);
    smoke(&first, "one");
    let second = perform_install(2);
    assert_eq!(second["previous"], first["active"]);
    smoke(&second, "two");
    let rolled = success(
        updater("rollback")
            .arg("--install-root")
            .arg(&root)
            .output()
            .unwrap(),
    );
    assert_eq!(rolled, status());
    assert_eq!(rolled["active"], first["active"]);
    assert_eq!(rolled["previous"], second["active"]);
    smoke(&rolled, "rollback");
    assert!(!never_runtime.exists());
    for info in [first, second] {
        fs::set_permissions(
            Path::new(info["active"].as_str().unwrap()),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }
}
