use super::*;
use flate2::bufread::GzDecoder;
use std::{
    collections::HashSet,
    io::{BufRead, BufReader},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
};
use tempfile::TempDir;

const EXECUTABLES: &[&[u8]] = &[
    b"pilsner",
    b"pilsner-terminal-worker",
    b"pilsner-mcp",
    b"pilsner-automation",
    b"pilsner-hub",
    b"pilsner-hub-connector",
    b"pilsner-relay",
];
const DOCUMENTS: &[&[u8]] = &[b"README.md", b"LICENSE", b"LICENSE-APACHE", b"NOTICE"];
const MAX_FILE: u64 = 512 * 1024 * 1024;
const MAX_EXPANDED: u64 = 2 * 1024 * 1024 * 1024;
const MAX_PADDING: usize = 20 * 1024;
const MARKER: &str = "install-root.json";
const POINTERS: &str = "installation.json";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RootMarker {
    schema: u16,
    channel: String,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    version: String,
    sequence: u64,
    metadata_digest: String,
}

impl Generation {
    fn from_checkpoint(checkpoint: &Checkpoint) -> Self {
        Self {
            version: checkpoint.version.clone(),
            sequence: checkpoint.sequence,
            metadata_digest: checkpoint.digest.clone(),
        }
    }

    fn path(&self, root: &Path) -> Result<PathBuf> {
        ensure!(
            version(&self.version).is_some()
                && self.sequence > 0
                && hex::<32>(&self.metadata_digest).is_some(),
            "Invalid installed generation"
        );
        Ok(root.join(format!(
            "v{}-{}-{}",
            self.version, self.sequence, self.metadata_digest
        )))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pointers {
    schema: u16,
    active: Generation,
    previous: Option<Generation>,
}

fn read_optional<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match open_input(path) {
        Ok(file) => Ok(Some(serde_json::from_slice(&read_bounded(
            file,
            MAX_METADATA,
        )?)?)),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn write_atomic(root: &Path, name: &str, value: &impl Serialize, replace: bool) -> Result<()> {
    let mut file = NamedTempFile::new_in(root)?;
    serde_json::to_writer(file.as_file_mut(), value)?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(root.join(name))?;
    } else {
        file.persist_noclobber(root.join(name))?;
    }
    sync_directory(root)
}

fn hold_root(path: &Path, channel: &str, initialize: bool) -> Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0,
        "Install root must be a private directory, not a symlink"
    );
    let marker = path.join(MARKER);
    if !marker.exists() {
        ensure!(initialize, "Install root is not initialized");
        for entry in fs::read_dir(path)? {
            let name = entry?.file_name();
            ensure!(
                name == ".install.lock" || name == MARKER,
                "Install root must be empty"
            );
        }
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path.join(".install.lock"))?;
    ensure!(lock.metadata()?.is_file(), "Invalid install lock");
    fs2::FileExt::try_lock_exclusive(&lock)
        .context("Another operation is using this install root")?;
    if let Some(marker) = read_optional::<RootMarker>(&marker)? {
        ensure!(
            marker.schema == 1 && marker.channel == channel,
            "Install root has a different channel"
        );
    } else {
        for entry in fs::read_dir(path)? {
            ensure!(
                entry?.file_name() == ".install.lock",
                "Install root must be empty"
            );
        }
        write_atomic(
            path,
            MARKER,
            &RootMarker {
                schema: 1,
                channel: channel.into(),
            },
            false,
        )?;
    }
    Ok(lock)
}

fn pointers(root: &Path) -> Result<Option<Pointers>> {
    let value: Option<Pointers> = read_optional(&root.join(POINTERS))?;
    if let Some(pointers) = &value {
        ensure!(pointers.schema == 1, "Invalid installation pointer format");
        pointers.active.path(root)?;
        if let Some(prior) = &pointers.previous {
            prior.path(root)?;
            ensure!(
                prior != &pointers.active,
                "Installation pointers are identical"
            );
        }
    }
    Ok(value)
}

fn write_file(path: &Path, data: &mut impl Read, mode: u32) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    std::io::copy(data, &mut file)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.sync_all()?;
    Ok(())
}

fn verify_file(path: &Path, data: &mut impl Read, mode: u32) -> Result<()> {
    let mut file = open_input(path)?;
    ensure!(
        file.metadata()?.permissions().mode() & 0o777 == mode,
        "Installed file mode changed"
    );
    let mut expected = [0; 32 * 1024];
    let mut actual = [0; 32 * 1024];
    loop {
        let n = data.read(&mut expected)?;
        if n == 0 {
            ensure!(file.read(&mut actual[..1])? == 0, "Installed file changed");
            return Ok(());
        }
        file.read_exact(&mut actual[..n])
            .context("Installed file changed")?;
        ensure!(expected[..n] == actual[..n], "Installed file changed");
    }
}

fn archive_files(archive: File, root: &Path, extract: bool) -> Result<()> {
    let mut decoder = GzDecoder::new(BufReader::new(archive)).take(MAX_EXPANDED + 1);
    let mut tar = tar::Archive::new(&mut decoder);
    let mut seen = HashSet::new();
    for entry in tar.entries()?.raw(true) {
        let mut entry = entry?;
        ensure!(
            entry.header().as_ustar().is_some() && entry.header().entry_type().is_file(),
            "Archive entries must be regular USTAR files"
        );
        let name = entry.path_bytes();
        let (source_mode, mode) = if EXECUTABLES.contains(&name.as_ref()) {
            (0o755, 0o555)
        } else if DOCUMENTS.contains(&name.as_ref()) {
            (0o644, 0o444)
        } else {
            bail!("Archive contains an unexpected path");
        };
        ensure!(
            seen.insert(name.to_vec()),
            "Archive contains a duplicate path"
        );
        ensure!(
            entry.header().mode()? == source_mode,
            "Unexpected archive file mode"
        );
        ensure!(
            (1..=MAX_FILE).contains(&entry.size()),
            "Archive file exceeds its size limit or is empty"
        );
        let path = root.join(std::str::from_utf8(&name)?);
        if extract {
            write_file(&path, &mut entry, mode)?;
        } else {
            verify_file(&path, &mut entry, mode)?;
        }
    }
    ensure!(
        seen.len() == EXECUTABLES.len() + DOCUMENTS.len(),
        "Archive is missing required files"
    );
    // tar stops at the first zero block. Check the rest and force gzip CRC validation.
    let mut padding = Vec::new();
    (&mut decoder)
        .take((MAX_PADDING + 1) as u64)
        .read_to_end(&mut padding)?;
    ensure!(
        (512..=MAX_PADDING).contains(&padding.len())
            && padding.len().is_multiple_of(512)
            && padding.iter().all(|byte| *byte == 0)
            && decoder.limit() > 0,
        "Archive has invalid or excessive trailing data"
    );
    ensure!(
        decoder.into_inner().into_inner().fill_buf()?.is_empty(),
        "Archive has extra gzip data"
    );
    Ok(())
}

fn verify_generation(
    root: &Path,
    generation: &Generation,
    key: &VerifyingKey,
    channel: &str,
) -> Result<()> {
    let dir = generation.path(root)?;
    let attributes = fs::symlink_metadata(&dir)?;
    ensure!(
        attributes.is_dir() && attributes.permissions().mode() & 0o777 == 0o555,
        "Installed generation is not an immutable directory"
    );
    let raw = read_bounded(open_input(&dir.join(".metadata.json"))?, MAX_METADATA)?;
    let (metadata, checkpoint) = decode(&raw, key, channel, None)?;
    ensure!(
        Generation::from_checkpoint(&checkpoint) == *generation,
        "Installed generation metadata changed"
    );
    let archive = dir.join(".archive.tar.gz");
    let mut file = open_input(&archive)?;
    use std::io::{Seek, SeekFrom};
    copy_verify(&file, &metadata.archive, std::io::sink())?;
    file.seek(SeekFrom::Start(0))?;
    archive_files(file, &dir, false)?;
    ensure!(
        fs::read_dir(&dir)?.count() == EXECUTABLES.len() + DOCUMENTS.len() + 2,
        "Installed generation contains unexpected files"
    );
    Ok(())
}

pub(super) fn execute(
    source: &Source,
    root: &Path,
    metadata: &Metadata,
    checkpoint: &Checkpoint,
    key: &VerifyingKey,
    raw: &[u8],
) -> Result<serde_json::Value> {
    let root_path = root.canonicalize()?;
    let state_path = source.state_dir.canonicalize()?;
    ensure!(
        !root_path.starts_with(&state_path) && !state_path.starts_with(&root_path),
        "Install root and update state must be separate"
    );
    let _root_lock = hold_root(root, &source.channel, true)?;
    let prior = pointers(root)?;
    let generation = Generation::from_checkpoint(checkpoint);
    if let Some(prior) = &prior {
        if generation == prior.active {
            let _state_lock = lock_state(&source.state_dir)?;
            require_checkpoint(&source.state_dir, checkpoint)?;
            check_current(metadata, now()?)?;
            verify_generation(root, &prior.active, key, &source.channel)?;
            return result(root, prior);
        }
        ensure!(
            generation.sequence > prior.active.sequence
                && version(&generation.version) > version(&prior.active.version),
            "Install must advance the active version"
        );
    }
    {
        let _state_lock = lock_state(&source.state_dir)?;
        require_checkpoint(&source.state_dir, checkpoint)?;
        check_current(metadata, now()?)?;
    }
    let destination = generation.path(root)?;
    // If a crash left a complete version before the pointer update, reverify and reuse it.
    if destination.try_exists()? {
        verify_generation(root, &generation, key, &source.channel)?;
    } else {
        let temp = TempDir::new_in(root)?;
        let archive = temp.path().join(".archive.tar.gz");
        let mut copy = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&archive)?;
        copy_verify(
            &open_input(&source.state_dir.join(&metadata.archive.file))?,
            &metadata.archive,
            &mut copy,
        )?;
        copy.set_permissions(fs::Permissions::from_mode(0o444))?;
        copy.sync_all()?;
        archive_files(open_input(&archive)?, temp.path(), true)?;
        write_file(&temp.path().join(".metadata.json"), &mut &raw[..], 0o444)?;
        sync_directory(temp.path())?;
        let _state_lock = lock_state(&source.state_dir)?;
        require_checkpoint(&source.state_dir, checkpoint)?;
        check_current(metadata, now()?)?;
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o555))?;
        if let Err(error) = rustix::fs::renameat_with(
            rustix::fs::CWD,
            temp.path(),
            rustix::fs::CWD,
            &destination,
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            // Let TempDir remove the rejected tree without touching the existing destination.
            let _ = fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700));
            return Err(error.into());
        }
        sync_directory(&destination)?;
        sync_directory(root)?;
    }
    let _state_lock = lock_state(&source.state_dir)?;
    require_checkpoint(&source.state_dir, checkpoint)?;
    check_current(metadata, now()?)?;
    let replace = prior.is_some();
    let pointers = Pointers {
        schema: 1,
        active: generation,
        previous: prior.map(|p| p.active),
    };
    write_atomic(root, POINTERS, &pointers, replace)?;
    result(root, &pointers)
}

pub(super) fn rollback(root: &Path, trust: &Path, channel: &str) -> Result<serde_json::Value> {
    ensure!(channel_name(channel), "Invalid update channel");
    let key = read_trust_key(trust)?;
    let _lock = hold_root(root, channel, false)?;
    let prior = pointers(root)?.context("No version is active")?;
    let active = prior.previous.context("No previous version is available")?;
    ensure!(
        active.sequence < prior.active.sequence
            && version(&active.version) < version(&prior.active.version),
        "Previous version is not older than the active version"
    );
    verify_generation(root, &active, &key, channel)?;
    let pointers = Pointers {
        schema: 1,
        active,
        previous: Some(prior.active),
    };
    write_atomic(root, POINTERS, &pointers, true)?;
    result(root, &pointers)
}

pub(super) fn status(root: &Path, trust: &Path, channel: &str) -> Result<serde_json::Value> {
    ensure!(channel_name(channel), "Invalid update channel");
    let key = read_trust_key(trust)?;
    let _lock = hold_root(root, channel, false)?;
    let current = pointers(root)?.context("No version is active")?;
    verify_generation(root, &current.active, &key, channel)?;
    result(root, &current)
}

fn result(root: &Path, pointers: &Pointers) -> Result<serde_json::Value> {
    let root = root.canonicalize()?;
    let active = pointers.active.path(&root)?;
    Ok(serde_json::json!({
        "active": active, "active_version": pointers.active.version,
        "active_cli": active.join("pilsner"),
        "active_terminal_worker": active.join("pilsner-terminal-worker"),
        "previous": pointers.previous.as_ref().map(|p| p.path(&root)).transpose()?
    }))
}
