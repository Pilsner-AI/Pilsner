//! Offline signing of reviewed Linux release manifests. This binary is never distributed.
#![forbid(unsafe_code)]

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::{Args, Parser, Subcommand};
use ed25519_dalek::{Signer, SigningKey};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use semver::Version;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;
use zeroize::Zeroizing;

const PREFIX: &[u8] = b"pilsner/update-metadata/v1\0";
const MAX_SIZE: u64 = 1024 * 1024 * 1024;

#[derive(Parser)]
#[command(about = "Create signed Pilsner Linux update metadata offline")]
struct Cli {
    #[command(flatten)]
    input: Input,
    #[command(subcommand)]
    operation: Operation,
}

#[derive(Args)]
struct Input {
    #[arg(long)]
    manifest: PathBuf,
    #[arg(long)]
    archive: PathBuf,
    /// New output directory for the signed channel and the public key.
    #[arg(long)]
    output: PathBuf,
    #[arg(long, value_parser = ["stable", "beta"])]
    channel: String,
}

#[derive(Subcommand)]
enum Operation {
    /// Sign a local candidate with a disposable key and an unresolvable download host.
    Rehearse,
    /// Use the separate release identity with an independently reviewed manifest digest.
    Sign {
        #[arg(long)]
        manifest_sha256: String,
        #[arg(long)]
        key_file: PathBuf,
        #[arg(long)]
        trust_key: PathBuf,
        #[arg(long)]
        ledger: PathBuf,
        /// Exact HTTPS URL of this archive at the distribution origin.
        #[arg(long)]
        archive_url: Url,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    product: String,
    version: String,
    commit: String,
    publishable: bool,
    release_mode: String,
    parity: BTreeMap<String, u64>,
    blockers: Vec<String>,
    package: PathBuf,
    sha256: String,
    files: Vec<String>,
}

fn regular(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected regular file");
    Ok(file)
}

fn bounded(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    regular(path)?.take(65537).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536, "Input too large");
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|value| format!("{value:02x}")).collect()
}

fn release_key(path: &Path, trust: &Path) -> Result<SigningKey> {
    let mut file = regular(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let info = file.metadata()?;
        ensure!(
            info.mode() & 0o077 == 0 && info.nlink() == 1,
            "Signing seed must be private"
        );
    }
    ensure!(
        file.metadata()?.len() == 32,
        "Expected a raw 32-byte release seed"
    );
    let mut bytes = Zeroizing::new([0u8; 32]);
    file.read_exact(bytes.as_mut())?;
    let key = SigningKey::from_bytes(&bytes);
    let public = String::from_utf8(bounded(trust)?)?;
    ensure!(
        public.trim() == hex(key.verifying_key().as_bytes()),
        "Wrong release identity"
    );
    Ok(key)
}

fn version(text: &str, channel: &str) -> Result<Version> {
    let parsed = Version::parse(text)?;
    ensure!(
        parsed.build.is_empty(),
        "Release build metadata is not supported"
    );
    if !parsed.pre.is_empty() {
        let beta = parsed
            .pre
            .as_str()
            .strip_prefix("beta.")
            .context("Invalid prerelease")?;
        ensure!(
            channel == "beta" && beta.parse::<u64>().is_ok_and(|n| n > 0),
            "Invalid beta or channel"
        );
    }
    Ok(parsed)
}

struct Artifact {
    version: Version,
    name: String,
    size: u64,
    digest: String,
}

impl Artifact {
    fn verify(input: &Input, approval: Option<&str>) -> Result<Self> {
        let raw = bounded(&input.manifest)?;
        let manifest: Manifest = serde_json::from_slice(&raw)?;
        if let Some(digest) = approval {
            ensure!(hex(&Sha256::digest(&raw)) == digest, "Unreviewed manifest");
            ensure!(
                manifest.publishable
                    && manifest.release_mode == "qualified"
                    && manifest.blockers.is_empty()
                    && manifest
                        .parity
                        .get("verified")
                        .is_some_and(|count| *count > 0)
                    && manifest.parity.iter().all(|(state, count)| matches!(
                        state.as_str(),
                        "verified" | "excluded"
                    ) || *count == 0),
                "Release is not qualified"
            );
        } else {
            ensure!(
                !manifest.publishable && manifest.release_mode == "candidate",
                "Rehearsals require a candidate manifest"
            );
        }
        ensure!(
            manifest.product == "Pilsner"
                && manifest.commit.len() == 40
                && manifest.commit.bytes().all(|c| c.is_ascii_hexdigit())
                && manifest.files
                    == [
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
                        "NOTICE"
                    ],
            "Unexpected release content"
        );
        let version = version(&manifest.version, &input.channel)?;
        let name = format!(
            "pilsner-linux-x86_64-{version}-{}.tar.gz",
            &manifest.commit[..8]
        );
        for path in [&manifest.package, &input.archive] {
            ensure!(
                path.file_name().and_then(|s| s.to_str()) == Some(&name),
                "Archive name mismatch"
            );
        }
        let mut archive = regular(&input.archive)?.take(MAX_SIZE + 1);
        let mut hasher = Sha256::new();
        let mut size = 0;
        let mut buffer = [0; 64 * 1024];
        loop {
            let read = match archive.read(&mut buffer) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            size += read as u64;
        }
        ensure!((1..=MAX_SIZE).contains(&size), "Invalid archive size");
        let digest = hex(&hasher.finalize());
        ensure!(digest == manifest.sha256, "Archive SHA-256 mismatch");
        Ok(Self {
            version,
            name,
            size,
            digest,
        })
    }
}

fn issue(
    db: &mut Connection,
    key: &SigningKey,
    channel: &str,
    artifact: &Artifact,
    url: &Url,
    now: i64,
) -> Result<Vec<u8>> {
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query().is_none()
            && url.path_segments().and_then(|mut parts| parts.next_back()) == Some(&artifact.name)
            && url.as_str().len() <= 2048,
        "Expected direct HTTPS archive URL"
    );

    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS signed_updates (
        channel TEXT NOT NULL, sequence INTEGER NOT NULL, version TEXT NOT NULL,
        sha256 TEXT NOT NULL, signer TEXT NOT NULL, issued_at INTEGER NOT NULL,
        envelope BLOB NOT NULL, PRIMARY KEY (channel, sequence)
    ) STRICT;",
    )?;
    let public = hex(key.verifying_key().as_bytes());
    let prior = tx
        .query_row(
            "SELECT sequence,version,sha256,signer,issued_at FROM signed_updates
         WHERE channel=?1 ORDER BY sequence DESC LIMIT 1",
            [channel],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    let sequence = if let Some((previous, text, digest, signer, issued)) = prior {
        let floor = version(&text, channel)?;
        ensure!(
            signer == public && issued <= now,
            "Signing identity or clock changed"
        );
        ensure!(artifact.version >= floor, "Cannot sign an older update");
        ensure!(
            artifact.version != floor || artifact.digest == digest,
            "A published version cannot change bytes"
        );
        previous.checked_add(1).context("Sequence exhausted")?
    } else {
        1
    };
    let release = artifact.version.to_string();
    let payload = serde_json::to_vec(&json!({
        "schema":1,"product":"pilsner","channel":channel,"target":"linux-x86_64",
        "version":release,"sequence":sequence,"issued_at":now,"expires_at":now+14*86400,
        "archive":{"file":artifact.name,"url":url.as_str(),"sha256":artifact.digest,"size":artifact.size}
    }))?;
    let signature = key.sign(&[PREFIX, &payload].concat());
    let envelope = serde_json::to_vec(&json!({
        "payload":URL_SAFE_NO_PAD.encode(&payload),"signature":hex(&signature.to_bytes())
    }))?;
    tx.execute(
        "INSERT INTO signed_updates VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            channel,
            sequence,
            release,
            artifact.digest,
            public,
            now,
            envelope
        ],
    )?;
    tx.commit()?;
    Ok(envelope)
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut output = File::create_new(path)?;
    output.write_all(data)?;
    output.sync_all()?;
    Ok(())
}

fn run(cli: Cli) -> Result<()> {
    let input = cli.input;
    ensure!(!input.output.try_exists()?, "Choose a new output directory");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?;
    let (key, envelope) = match cli.operation {
        Operation::Rehearse => {
            let artifact = Artifact::verify(&input, None)?;
            let mut seed = Zeroizing::new([0; 32]);
            getrandom::fill(seed.as_mut()).map_err(|_| anyhow::anyhow!("No system entropy"))?;
            let key = SigningKey::from_bytes(&seed);
            let url = Url::parse(&format!("https://rehearsal.invalid/{}", artifact.name))?;
            let envelope = issue(
                &mut Connection::open_in_memory()?,
                &key,
                &input.channel,
                &artifact,
                &url,
                now,
            )?;
            (key, envelope)
        }
        Operation::Sign {
            manifest_sha256,
            key_file,
            trust_key,
            ledger,
            archive_url,
        } => {
            let artifact = Artifact::verify(&input, Some(&manifest_sha256))?;
            let key = release_key(&key_file, &trust_key)?;
            let mut db = Connection::open_with_flags(
                &ledger,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                    | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?;
            db.pragma_update(None, "synchronous", "FULL")?;
            let envelope = issue(&mut db, &key, &input.channel, &artifact, &archive_url, now)?;
            (key, envelope)
        }
    };
    std::fs::create_dir(&input.output)?;
    write_new(
        &input.output.join("update-key.pub"),
        hex(key.verifying_key().as_bytes()).as_bytes(),
    )?;
    write_new(
        &input.output.join(format!("{}.json", input.channel)),
        &envelope,
    )?;
    #[cfg(unix)]
    File::open(input.output)?.sync_all()?;
    Ok(())
}

fn main() -> Result<()> {
    run(Cli::parse())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use ed25519_dalek::Signature;
    use serde_json::Value;

    fn candidate(text: &str, digest: &str) -> Artifact {
        Artifact {
            version: version(text, "beta").unwrap(),
            name: format!("pilsner-linux-x86_64-{text}-abc123de.tar.gz"),
            size: 87,
            digest: digest.repeat(64),
        }
    }

    #[test]
    fn restart_preserves_sequence_rejects_changed_bytes_and_prevents_rollback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("ledger.db");
        let key = SigningKey::from_bytes(&[32; 32]);
        let sign = |artifact: Artifact, signer: &SigningKey, now| {
            let url = Url::parse(&format!("https://example.invalid/{}", artifact.name))?;
            let bytes = issue(
                &mut Connection::open(&path)?,
                signer,
                "beta",
                &artifact,
                &url,
                now,
            )?;
            let envelope: Value = serde_json::from_slice(&bytes)?;
            let payload = URL_SAFE_NO_PAD.decode(envelope["payload"].as_str().unwrap())?;
            let signature = envelope["signature"].as_str().unwrap();
            let signature: Vec<u8> = (0..128)
                .step_by(2)
                .map(|i| u8::from_str_radix(&signature[i..i + 2], 16).unwrap())
                .collect();
            key.verifying_key().verify_strict(
                &[PREFIX, &payload].concat(),
                &Signature::from_slice(&signature)?,
            )?;
            let metadata: Value = serde_json::from_slice(&payload)?;
            assert_eq!(metadata["archive"]["sha256"], artifact.digest);
            Ok::<_, anyhow::Error>(metadata["sequence"].as_i64().unwrap())
        };
        assert_eq!(sign(candidate("0.2.0-beta.2", "a"), &key, 100)?, 1);
        assert_eq!(sign(candidate("0.2.0-beta.10", "b"), &key, 101)?, 2);
        assert!(sign(candidate("0.2.0-beta.3", "c"), &key, 102).is_err());
        assert!(sign(candidate("0.2.0-beta.10", "c"), &key, 102).is_err());
        assert!(
            sign(
                candidate("0.2.0", "c"),
                &SigningKey::from_bytes(&[4; 32]),
                102
            )
            .is_err()
        );
        assert!(sign(candidate("0.2.0", "c"), &key, 99).is_err());
        assert_eq!(sign(candidate("0.2.0-beta.10", "b"), &key, 103)?, 3);
        assert_eq!(sign(candidate("0.2.0", "c"), &key, 104)?, 4);
        assert!(sign(candidate("0.2.0-beta.11", "d"), &key, 105).is_err());
        Ok(())
    }

    #[test]
    fn refuses_candidates_before_accessing_release_credentials() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let input = Input {
            archive: dir
                .path()
                .join("pilsner-linux-x86_64-0.2.0-beta.1-01234567.tar.gz"),
            manifest: dir.path().join("manifest.json"),
            output: dir.path().join("new"),
            channel: "beta".to_owned(),
        };
        // Cover several complete reads and one short final read.
        let archive = b"temporary packaging fixture".repeat(5000);
        std::fs::write(&input.archive, &archive)?;
        let mut manifest = json!({
            "product":"Pilsner","version":"0.2.0-beta.1","commit":"01234567".repeat(5),
            "package":input.archive,"release_mode":"candidate","publishable":false,
            "parity":{"verified":9,"inventoried":1},"blockers":["missing tests"],
            "sha256":hex(&Sha256::digest(&archive)),
            "files":["pilsner","pilsner-terminal-worker","pilsner-mcp","pilsner-automation",
                     "pilsner-hub","pilsner-hub-connector","pilsner-relay","README.md",
                     "LICENSE","LICENSE-APACHE","NOTICE"]
        });
        let save = |value: &Value| {
            let data = serde_json::to_vec(value)?;
            std::fs::write(&input.manifest, &data)?;
            Ok::<_, anyhow::Error>(hex(&Sha256::digest(&data)))
        };
        let digest = save(&manifest)?;
        assert!(Artifact::verify(&input, Some(&digest)).is_err());
        Artifact::verify(&input, None)?;
        manifest["release_mode"] = json!("qualified");
        manifest["publishable"] = json!(true);
        manifest["blockers"] = json!([]);
        assert!(Artifact::verify(&input, Some(&save(&manifest)?)).is_err());
        manifest["parity"]["inventoried"] = json!(0);
        let approved = save(&manifest)?;
        assert!(Artifact::verify(&input, Some(&digest)).is_err());
        let verified = Artifact::verify(&input, Some(&approved))?;
        assert_eq!(verified.size, archive.len() as u64);
        std::fs::write(&input.archive, b"post-review substitution")?;
        assert!(Artifact::verify(&input, Some(&approved)).is_err());
        assert!(!input.output.exists());
        Ok(())
    }
}
