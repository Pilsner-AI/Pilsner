//! Revision-checked editing of the raw project configuration, without running automation.
use crate::config::ConfigFile;
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, Metadata, OpenOptions},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{self, ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_BYTES: usize = 256 * 1024;
const NATIVE: &str = ConfigFile::Pilsner.filename();
static EDIT_LOCKS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Revision {
    pub mtime_ms: f64,
    pub size: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub config: Option<Value>,
    pub revision: Option<Revision>,
}

#[derive(Debug, Serialize)]
#[serde(
    tag = "code",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum EditError {
    ProjectNotFound,
    InvalidProjectConfig,
    StaleProjectConfig { current_revision: Option<Revision> },
    WriteFailed,
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ProjectNotFound => "project not found",
            Self::InvalidProjectConfig => "invalid project config",
            Self::StaleProjectConfig { .. } => "project config revision changed",
            Self::WriteFailed => "could not write project config",
        })
    }
}
impl std::error::Error for EditError {}

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Stamp {
    fn new(metadata: &Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use cap_std::fs::MetadataExt as _;
        Ok(Self {
            dev: MetadataExt::dev(metadata),
            ino: MetadataExt::ino(metadata),
            size: metadata.len(),
            modified: metadata.modified()?.into_std(),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    fn revision(&self) -> Revision {
        let millis = |time: std::time::Duration| {
            time.as_secs() as f64 * 1000.0 + f64::from(time.subsec_nanos()) / 1_000_000.0
        };
        Revision {
            mtime_ms: match self.modified.duration_since(UNIX_EPOCH) {
                Ok(time) => millis(time),
                Err(error) => -millis(error.duration()),
            },
            size: self.size,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Selected {
    source: ConfigFile,
    stamp: Stamp,
}

type Result<T> = std::result::Result<T, EditError>;

/// Read the selected document. Missing config is represented independently of invalid config.
pub fn read(root: &Path) -> Result<Snapshot> {
    let dir = open_root(root)?;
    let selected = selected(&dir)?;
    let config = selected
        .as_ref()
        .map(|file| read_selected(&dir, file))
        .transpose()?;
    Ok(Snapshot {
        config,
        revision: revision(selected.as_ref()),
    })
}

/// Replace the native config only if the selected contents still match the supplied revision.
pub fn write(root: &Path, config: Value, expected: Option<Revision>) -> Result<Snapshot> {
    write_if(root, config, expected, || true)?.ok_or(EditError::WriteFailed)
}

/// Recheck a live grant after staging, before the final file check and publication.
/// A withdrawn grant returns None and discards the staging file.
pub fn write_if(
    root: &Path,
    config: Value,
    expected: Option<Revision>,
    may_publish: impl FnOnce() -> bool,
) -> Result<Option<Snapshot>> {
    let content = encode(&config)?;
    let dir = open_root(root)?;
    let metadata = dir.dir_metadata().map_err(|_| EditError::ProjectNotFound)?;
    let lock = &EDIT_LOCKS[((MetadataExt::ino(&metadata) ^ MetadataExt::dev(&metadata))
        % EDIT_LOCKS.len() as u64) as usize];
    let _guard = lock.lock().map_err(|_| EditError::WriteFailed)?;
    let before = selected(&dir)?;
    if revision(before.as_ref()) != expected {
        return Err(stale(before.as_ref()));
    }
    if let Some(file) = &before {
        // A forged or guessed revision must not permit replacing an invalid selected file.
        read_selected(&dir, file)?;
    }
    let name = format!(".pilsner-config-{}.tmp", uuid::Uuid::new_v4().simple());
    let mut options = nofollow(false);
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut staged = dir
        .open_with(&name, &options)
        .map_err(|_| EditError::WriteFailed)?;
    let temp = Temp { dir: &dir, name };
    staged
        .write_all(&content)
        .map_err(|_| EditError::WriteFailed)?;
    let existing_native = before
        .as_ref()
        .is_some_and(|file| file.source == ConfigFile::Pilsner);
    if existing_native {
        let metadata = dir
            .symlink_metadata(NATIVE)
            .map_err(|_| stale(selected(&dir).ok().flatten().as_ref()))?;
        if metadata.is_file() {
            staged
                .set_permissions(metadata.permissions())
                .map_err(|_| EditError::WriteFailed)?;
        }
    }
    let mut saved = staged_revision(&staged)?;
    if expected.as_ref() == Some(&saved) {
        // Same-size saves on coarse clocks must not reuse the previous token.
        // Change only the unpublished staging inode and verify the result.
        let altered = SystemTime::now()
            .checked_add(Duration::from_secs(2))
            .ok_or(EditError::WriteFailed)?;
        let file = staged.into_std();
        file.set_modified(altered)
            .map_err(|_| EditError::WriteFailed)?;
        staged = cap_std::fs::File::from_std(file);
        saved = staged_revision(&staged)?;
        if expected.as_ref() == Some(&saved) {
            return Err(EditError::WriteFailed);
        }
    }
    staged.sync_all().map_err(|_| EditError::WriteFailed)?;
    if !may_publish() {
        return Ok(None);
    }
    let current = selected(&dir)?;
    if current != before {
        return Err(stale(current.as_ref()));
    }
    drop(staged);
    if existing_native {
        // External writers cannot be serialized with the host. The final stat
        // and rename are separate; a late replacement is never followed.
        dir.rename(&temp.name, &dir, NATIVE)
            .map_err(|_| EditError::WriteFailed)?;
    } else {
        // A same-directory hard link publishes fully written bytes and refuses
        // a concurrent native creation, including when migrating from legacy.
        match dir.hard_link(&temp.name, &dir, NATIVE) {
            Ok(()) => (),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                return Err(stale(selected(&dir).ok().flatten().as_ref()));
            }
            Err(_) => return Err(EditError::WriteFailed),
        }
    }
    Ok(Some(Snapshot {
        config: Some(config),
        revision: Some(saved),
    }))
}

fn staged_revision(file: &cap_std::fs::File) -> Result<Revision> {
    Stamp::new(&file.metadata().map_err(|_| EditError::WriteFailed)?)
        .map(|stamp| stamp.revision())
        .map_err(|_| EditError::WriteFailed)
}

struct Temp<'a> {
    dir: &'a Dir,
    name: String,
}
impl Drop for Temp<'_> {
    fn drop(&mut self) {
        let _ = self.dir.remove_file(&self.name);
    }
}

fn open_root(root: &Path) -> Result<Dir> {
    if !root.is_absolute() {
        return Err(EditError::ProjectNotFound);
    }
    let mut anchor = PathBuf::new();
    let mut dir: Option<Dir> = None;
    for component in root.components() {
        match component {
            Component::Prefix(_) | Component::RootDir if dir.is_none() => {
                anchor.push(component);
            }
            Component::Normal(name) => {
                let parent = match dir.take() {
                    Some(dir) => dir,
                    None => Dir::open_ambient_dir(&anchor, ambient_authority())
                        .map_err(|_| EditError::ProjectNotFound)?,
                };
                dir = Some(
                    parent
                        .open_dir_nofollow(name)
                        .map_err(|_| EditError::ProjectNotFound)?,
                );
            }
            Component::CurDir => (),
            _ => return Err(EditError::ProjectNotFound),
        }
    }
    match dir {
        Some(dir) => Ok(dir),
        None => Dir::open_ambient_dir(anchor, ambient_authority())
            .map_err(|_| EditError::ProjectNotFound),
    }
}

fn nofollow(read: bool) -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(read).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options
}

fn selected(dir: &Dir) -> Result<Option<Selected>> {
    for source in [ConfigFile::Pilsner, ConfigFile::Paseo] {
        match dir.symlink_metadata(source.filename()) {
            Ok(metadata) if metadata.is_file() && metadata.len() <= MAX_BYTES as u64 => {
                let stamp = Stamp::new(&metadata).map_err(|_| EditError::InvalidProjectConfig)?;
                return Ok(Some(Selected { source, stamp }));
            }
            Ok(_) => return Err(EditError::InvalidProjectConfig),
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(_) => return Err(EditError::InvalidProjectConfig),
        }
    }
    Ok(None)
}

fn revision(file: Option<&Selected>) -> Option<Revision> {
    file.map(|file| file.stamp.revision())
}
fn stale(current: Option<&Selected>) -> EditError {
    EditError::StaleProjectConfig {
        current_revision: revision(current),
    }
}

fn read_selected(dir: &Dir, expected: &Selected) -> Result<Value> {
    let mut file = dir
        .open_with(expected.source.filename(), &nofollow(true))
        .map_err(|_| EditError::InvalidProjectConfig)?;
    let stamp = |file: &cap_std::fs::File| {
        let metadata = file
            .metadata()
            .map_err(|_| EditError::InvalidProjectConfig)?;
        if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
            return Err(EditError::InvalidProjectConfig);
        }
        Stamp::new(&metadata).map_err(|_| EditError::InvalidProjectConfig)
    };
    let before = stamp(&file)?;
    if before != expected.stamp {
        return Err(stale(selected(dir)?.as_ref()));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| EditError::InvalidProjectConfig)?;
    if bytes.len() > MAX_BYTES {
        return Err(EditError::InvalidProjectConfig);
    }
    let current = selected(dir)?;
    if stamp(&file)? != before || current.as_ref() != Some(expected) {
        return Err(stale(current.as_ref()));
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| EditError::InvalidProjectConfig)?;
    validate(&value)?;
    Ok(value)
}

pub(crate) fn validate(value: &Value) -> Result<()> {
    let invalid = EditError::InvalidProjectConfig;
    let object = value.as_object().ok_or(invalid)?;
    if let Some(worktree) = object.get("worktree") {
        let worktree = worktree
            .as_object()
            .ok_or(EditError::InvalidProjectConfig)?;
        for key in ["setup", "teardown"] {
            if let Some(command) = worktree.get(key)
                && !(command.is_string()
                    || command
                        .as_array()
                        .is_some_and(|commands| commands.iter().all(Value::is_string)))
            {
                return Err(EditError::InvalidProjectConfig);
            }
        }
        if let Some(ports) = worktree.get("servicePorts") {
            let ports = ports.as_object().ok_or(EditError::InvalidProjectConfig)?;
            if !ports.contains_key("range") && !ports.contains_key("portScript")
                || ports
                    .get("range")
                    .is_some_and(|value| !value.as_str().is_some_and(valid_range))
                || ports.get("portScript").is_some_and(|value| {
                    !value.as_str().is_some_and(|value| !value.trim().is_empty())
                })
            {
                return Err(EditError::InvalidProjectConfig);
            }
        }
    }
    if let Some(scripts) = object.get("scripts")
        && !scripts
            .as_object()
            .is_some_and(|scripts| scripts.values().all(Value::is_object))
    {
        return Err(EditError::InvalidProjectConfig);
    }
    Ok(())
}

fn valid_range(value: &str) -> bool {
    let port = |text: &str| {
        if text.is_empty() || text.len() > 5 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse::<u16>().ok().filter(|port| *port != 0)
    };
    value.trim().split_once('-').is_some_and(|(start, end)| {
        port(start)
            .zip(port(end))
            .is_some_and(|(start, end)| start <= end)
    })
}

struct Bounded(Vec<u8>);
impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() >= MAX_BYTES - self.0.len() {
            return Err(io::Error::other("config exceeds byte limit"));
        }
        self.0.extend(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(config: &Value) -> Result<Vec<u8>> {
    validate(config)?;
    let mut bytes = Bounded(Vec::new());
    serde_json::to_writer_pretty(&mut bytes, config)
        .map_err(|_| EditError::InvalidProjectConfig)?;
    bytes.0.push(b'\n');
    Ok(bytes.0)
}
