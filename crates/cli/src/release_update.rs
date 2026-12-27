//! Verify signed Linux update metadata and stage the archive without installing it.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::{Args, Subcommand};
use ed25519_dalek::{Signature, VerifyingKey};
use reqwest::{Client, StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod daemon;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod install;

const TARGET: &str = "linux-x86_64";
const PREFIX: &[u8] = b"pilsner/update-metadata/v1\0";
const MAX_METADATA: usize = 16 * 1024;
const MAX_CA_BUNDLE: usize = 64 * 1024;
const MAX_ARCHIVE: u64 = 1024 * 1024 * 1024;
const MAX_LIFETIME: u64 = 30 * 24 * 60 * 60;

#[derive(Args)]
pub(super) struct Options {
    #[command(subcommand)]
    operation: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Authenticate channel metadata and record its rollback checkpoint.
    Check(Source),
    /// Download and stage the archive named by authenticated metadata.
    Download(Source),
    /// Activate a previously staged authenticated update in a private rehearsal root.
    Install {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        install_root: PathBuf,
    },
    /// Return a private rehearsal root to its verified previous version.
    Rollback(Installation),
    /// Verify the active rehearsal generation and return its executable paths.
    Status(Installation),
    /// Authenticate metadata and stage a verified local archive without extracting it.
    Stage {
        #[command(flatten)]
        source: Source,
        #[arg(long)]
        package: PathBuf,
    },
}

#[derive(Args)]
struct Installation {
    #[arg(long)]
    install_root: PathBuf,
    #[arg(long)]
    trust_key: PathBuf,
    #[arg(long, default_value = "stable")]
    channel: String,
}

#[derive(Args)]
struct Source {
    /// Exact signed envelope copied from an update distribution.
    #[arg(
        long,
        required_unless_present = "metadata_url",
        conflicts_with = "metadata_url"
    )]
    metadata: Option<PathBuf>,
    /// Direct HTTPS endpoint for signed metadata (redirects are refused).
    #[arg(
        long,
        required_unless_present = "metadata",
        conflicts_with = "metadata"
    )]
    metadata_url: Option<Url>,
    /// Independently provisioned Ed25519 public key as 64 hexadecimal digits.
    #[arg(long)]
    trust_key: PathBuf,
    /// Trust only the provided PEM CA roots for update HTTPS requests.
    #[arg(long)]
    tls_ca_file: Option<PathBuf>,
    /// Existing private directory dedicated to update state and staged archives.
    #[arg(long)]
    state_dir: PathBuf,
    #[arg(long, default_value = "stable")]
    channel: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    schema: u16,
    product: String,
    channel: String,
    target: String,
    version: String,
    sequence: u64,
    issued_at: u64,
    expires_at: u64,
    archive: Archive,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    file: String,
    url: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    schema: u16,
    channel: String,
    sequence: u64,
    version: String,
    digest: String,
}

// Within the same core, every numbered beta precedes the stable release.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Maturity {
    Beta(std::num::NonZeroU64),
    Stable,
}

type Version = ([u64; 3], Maturity);

fn version(text: &str) -> Option<Version> {
    fn number(part: &str) -> Option<u64> {
        if (part.len() > 1 && part.starts_with('0')) || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    }
    let (core, maturity) = match text.split_once("-beta.") {
        Some((core, beta)) => (core, Maturity::Beta(number(beta)?.try_into().ok()?)),
        None => (text, Maturity::Stable),
    };
    let mut parts = core.split('.');
    let fields = [
        number(parts.next()?)?,
        number(parts.next()?)?,
        number(parts.next()?)?,
    ];
    parts.next().is_none().then_some((fields, maturity))
}

fn hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut data = [0; N];
    for (index, value) in data.iter_mut().enumerate() {
        *value = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(data)
}

fn trusted_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn channel_name(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn decode(
    raw: &[u8],
    key: &VerifyingKey,
    channel: &str,
    current_time: Option<u64>,
) -> Result<(Metadata, Checkpoint)> {
    let envelope: Envelope = serde_json::from_slice(raw).context("Invalid update envelope")?;
    let payload = URL_SAFE_NO_PAD
        .decode(envelope.payload)
        .context("Invalid update payload")?;
    let signature = hex::<64>(&envelope.signature).context("Invalid update signature encoding")?;
    let signed = [PREFIX, &payload].concat();
    key.verify_strict(&signed, &Signature::from_bytes(&signature))
        .context("Update signature did not verify")?;
    let metadata: Metadata = serde_json::from_slice(&payload).context("Invalid signed metadata")?;
    ensure!(
        metadata.schema == 1
            && metadata.product == "pilsner"
            && metadata.target == TARGET
            && metadata.channel == channel,
        "Update product, channel or target does not match"
    );
    ensure!(
        metadata.sequence > 0
            && version(&metadata.version)
                .is_some_and(|(_, maturity)| { maturity == Maturity::Stable || channel == "beta" }),
        "Invalid update version or sequence"
    );
    check_current(&metadata, current_time.unwrap_or(metadata.issued_at))?;
    let archive = &metadata.archive;
    ensure!(
        archive
            .file
            .starts_with(&format!("pilsner-{TARGET}-{}-", metadata.version))
            && archive.file.ends_with(".tar.gz")
            && archive.file.len() <= 192
            && archive
                .file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
        "Invalid update archive name"
    );
    ensure!(
        Url::parse(&archive.url).is_ok_and(|url| trusted_url(&url))
            && (1..=MAX_ARCHIVE).contains(&archive.size)
            && hex::<32>(&archive.sha256).is_some(),
        "Invalid update archive metadata"
    );
    let checkpoint = Checkpoint {
        schema: 1,
        channel: metadata.channel.clone(),
        sequence: metadata.sequence,
        version: metadata.version.clone(),
        digest: Sha256::digest(payload)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    };
    Ok((metadata, checkpoint))
}

fn check_current(metadata: &Metadata, now: u64) -> Result<()> {
    ensure!(
        metadata.issued_at > 0
            && metadata.issued_at <= now
            && now < metadata.expires_at
            && metadata.expires_at - metadata.issued_at <= MAX_LIFETIME,
        "Update metadata is not current"
    );
    Ok(())
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn open_input(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "Update input must be a regular file"
    );
    Ok(file)
}

fn read_bounded(file: File, maximum: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take((maximum + 1) as u64).read_to_end(&mut data)?;
    ensure!(data.len() <= maximum, "Update metadata exceeds size limit");
    Ok(data)
}

fn https_client(source: &Source, timeout: Duration) -> Result<Client> {
    let mut builder = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .read_timeout(Duration::from_secs(15))
        .timeout(timeout);
    if let Some(path) = &source.tls_ca_file {
        let bundle = read_bounded(open_input(path)?, MAX_CA_BUNDLE)?;
        let certificates = reqwest::Certificate::from_pem_bundle(&bundle)
            .context("Invalid update TLS CA bundle")?;
        ensure!(!certificates.is_empty(), "Empty update TLS CA bundle");
        builder = builder.tls_certs_only(certificates);
    }
    Ok(builder.build()?)
}

async fn envelope(source: &Source) -> Result<Vec<u8>> {
    if let Some(path) = &source.metadata {
        return read_bounded(open_input(path)?, MAX_METADATA);
    }
    let url = source
        .metadata_url
        .as_ref()
        .context("Missing metadata source")?;
    ensure!(trusted_url(url), "Metadata requires a direct HTTPS URL");
    let client = https_client(source, Duration::from_secs(15))?;
    let mut response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Metadata request failed"))?;
    ensure!(
        response.status() == StatusCode::OK,
        "Metadata response must be HTTP 200 without a redirect"
    );
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Metadata response failed"))?
    {
        ensure!(
            data.len() + chunk.len() <= MAX_METADATA,
            "Update metadata exceeds size limit"
        );
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

fn lock_state(path: &Path) -> Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir(),
        "Update state must be a directory, not a symlink"
    );
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        ensure!(
            metadata.permissions().mode() & 0o077 == 0,
            "Update state directory must be private"
        );
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let lock = options.open(path.join(".update.lock"))?;
    ensure!(lock.metadata()?.is_file(), "Invalid update lock");
    fs2::FileExt::try_lock_exclusive(&lock)
        .context("Another update command is using this state directory")?;
    Ok(lock)
}

fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}

fn accept(state: &Path, candidate: &Checkpoint, installed: Version) -> Result<()> {
    let path = state.join("accepted.json");
    let latest = version(&candidate.version).context("Invalid candidate version")?;
    ensure!(
        latest >= installed,
        "Update would downgrade the installed version"
    );
    match open_input(&path) {
        Ok(file) => {
            let prior: Checkpoint = serde_json::from_slice(&read_bounded(file, MAX_METADATA)?)
                .context("Invalid update checkpoint")?;
            ensure!(
                prior.schema == 1
                    && prior.channel == candidate.channel
                    && prior.sequence > 0
                    && hex::<32>(&prior.digest).is_some(),
                "Update checkpoint is invalid or belongs to another channel"
            );
            let floor = version(&prior.version).context("Invalid checkpoint version")?;
            ensure!(
                candidate.sequence >= prior.sequence && latest >= floor,
                "Update metadata rolls back the checkpoint"
            );
            if candidate.sequence == prior.sequence {
                ensure!(
                    candidate == &prior,
                    "Update metadata changed at an accepted sequence"
                );
                return Ok(());
            }
        }
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) => {}
        Err(error) => return Err(error),
    }
    let mut staged = NamedTempFile::new_in(state)?;
    serde_json::to_writer(staged.as_file_mut(), candidate)?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    sync_directory(state)
}

struct ArchiveDigest {
    hash: Sha256,
    total: u64,
}

impl ArchiveDigest {
    fn new() -> Self {
        Self {
            hash: Sha256::new(),
            total: 0,
        }
    }

    fn add(&mut self, bytes: &[u8], archive: &Archive) -> Result<()> {
        self.total += bytes.len() as u64;
        ensure!(
            self.total <= archive.size,
            "Update archive size does not match"
        );
        self.hash.update(bytes);
        Ok(())
    }

    fn verify(self, archive: &Archive) -> Result<()> {
        ensure!(
            self.total == archive.size,
            "Update archive size does not match"
        );
        ensure!(
            hex::<32>(&archive.sha256)
                .is_some_and(|expected| self.hash.finalize().as_slice() == expected),
            "Update archive SHA-256 does not match"
        );
        Ok(())
    }
}

fn copy_verify(file: &File, archive: &Archive, mut output: impl Write) -> Result<()> {
    ensure!(
        file.metadata()?.len() == archive.size,
        "Update archive size does not match"
    );
    let mut input = file.take(archive.size + 1);
    let mut buffer = [0; 64 * 1024];
    let mut digest = ArchiveDigest::new();
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let bytes = &buffer[..count];
        digest.add(bytes, archive)?;
        output.write_all(bytes)?;
    }
    digest.verify(archive)
}

async fn download(source: &Source, archive: &Archive, output: &mut File) -> Result<()> {
    let client = https_client(source, Duration::from_secs(120))?;
    let url = Url::parse(&archive.url)?;
    let mut response = client
        .get(url)
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Update archive request failed"))?;
    ensure!(
        response.status() == StatusCode::OK,
        "Update archive response must be HTTP 200 without a redirect"
    );
    ensure!(
        response
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .all(|encoding| encoding.as_bytes().eq_ignore_ascii_case(b"identity"))
            && !response.headers().contains_key(header::CONTENT_RANGE),
        "Update archive response must be a complete unencoded body"
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|length| length == archive.size),
        "Update archive size does not match"
    );
    let mut digest = ArchiveDigest::new();
    while let Some(bytes) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Update archive response was interrupted"))?
    {
        digest.add(&bytes, archive)?;
        output.write_all(&bytes)?;
    }
    digest.verify(archive)
}

fn require_checkpoint(state: &Path, checkpoint: &Checkpoint) -> Result<()> {
    let stored: Checkpoint = serde_json::from_slice(&read_bounded(
        open_input(&state.join("accepted.json"))?,
        MAX_METADATA,
    )?)
    .context("Invalid update checkpoint")?;
    ensure!(
        &stored == checkpoint,
        "Update checkpoint changed during staging"
    );
    Ok(())
}

fn finalize(
    state: &Path,
    metadata: &Metadata,
    checkpoint: &Checkpoint,
    temp: NamedTempFile,
) -> Result<PathBuf> {
    // A different process can accept a newer version while this transfer is running.
    let _lock = lock_state(state)?;
    require_checkpoint(state, checkpoint)?;
    check_current(metadata, now()?)?;
    let destination = state.join(&metadata.archive.file);
    match temp.persist_noclobber(&destination) {
        Ok(_) => sync_directory(state)?,
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            copy_verify(
                &open_input(&destination)?,
                &metadata.archive,
                std::io::sink(),
            )
            .context("An existing staged archive differs; it was not overwritten")?;
            check_current(metadata, now()?)?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(destination)
}

fn read_trust_key(path: &Path) -> Result<VerifyingKey> {
    read_key(open_input(path)?)
}

fn read_key(file: File) -> Result<VerifyingKey> {
    let data = read_bounded(file, 128)?;
    let bytes =
        hex::<32>(std::str::from_utf8(&data)?.trim()).context("Invalid update public key")?;
    let key = VerifyingKey::from_bytes(&bytes).context("Invalid update public key")?;
    ensure!(!key.is_weak(), "Weak update public key");
    Ok(key)
}

pub(super) async fn execute(options: &Options) -> Result<serde_json::Value> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        bail!("This update command supports Linux x86_64 archives");
    }
    let source = match &options.operation {
        Operation::Check(source)
        | Operation::Download(source)
        | Operation::Stage { source, .. }
        | Operation::Install { source, .. } => source,
        Operation::Rollback(installation) | Operation::Status(installation) => {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                let Installation {
                    install_root,
                    trust_key,
                    channel,
                } = installation;
                if matches!(&options.operation, Operation::Rollback(_)) {
                    return install::rollback(install_root, trust_key, channel);
                }
                return install::status(install_root, trust_key, channel);
            }
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            {
                let _ = installation;
                unreachable!()
            }
        }
    };
    ensure!(channel_name(&source.channel), "Invalid update channel");
    let key = read_trust_key(&source.trust_key)?;
    let raw = envelope(source).await?;
    let (metadata, checkpoint) = decode(&raw, &key, &source.channel, Some(now()?))?;
    let installed = version(env!("CARGO_PKG_VERSION")).context("Unsupported installed version")?;
    let latest = version(&metadata.version).context("Invalid update version")?;
    if let Operation::Install { install_root, .. } = &options.operation {
        ensure!(
            latest >= installed,
            "Update would downgrade the installed version"
        );
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        return install::execute(source, install_root, &metadata, &checkpoint, &key, &raw);
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        {
            let _ = install_root;
            unreachable!()
        }
    }
    {
        let _lock = lock_state(&source.state_dir)?;
        check_current(&metadata, now()?)?;
        accept(&source.state_dir, &checkpoint, installed)?;
    }
    let path = if matches!(&options.operation, Operation::Check(_)) {
        None
    } else {
        ensure!(latest > installed, "This version is already installed");
        let mut temp = NamedTempFile::new_in(&source.state_dir)?;
        match &options.operation {
            Operation::Stage { package, .. } => {
                copy_verify(&open_input(package)?, &metadata.archive, temp.as_file_mut())?
            }
            Operation::Download(_) => {
                download(source, &metadata.archive, temp.as_file_mut()).await?
            }
            Operation::Check(_)
            | Operation::Install { .. }
            | Operation::Rollback(_)
            | Operation::Status(_) => {
                unreachable!()
            }
        }
        temp.as_file().sync_all()?;
        Some(finalize(&source.state_dir, &metadata, &checkpoint, temp)?)
    };
    Ok(serde_json::json!({
        "available": latest > installed, "current_version": env!("CARGO_PKG_VERSION"),
        "metadata": metadata, "staged_archive": path
    }))
}

pub(super) fn daemon_updater(home: &Path) -> Option<pilsner_daemon::DaemonUpdater> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return daemon::updater(home);
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        let _ = home;
        None
    }
}

pub(super) fn verify_daemon_replacement(
    home: &Path,
    update: &pilsner_daemon::PendingDaemonUpdate,
) -> Result<()> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return daemon::verify_replacement(home, update);
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        let _ = (home, update);
        bail!("Daemon update is unavailable on this platform");
    }
}
