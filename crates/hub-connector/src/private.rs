//! Owner-only, no-follow files shared by the CLI and connector.
use anyhow::{Context, Result, bail, ensure};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{
        Dir, DirBuilder, DirBuilderExt, File, Metadata, MetadataExt, OpenOptions, OpenOptionsExt,
    },
};

use std::{
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const ACCESS: &str = "Cannot access private Hub state under PILSNER_HOME";
const INVALID: &str = "Invalid private Hub record";
const LIMIT: usize = 128 * 1024;

pub fn directory(home: &Path, create: bool) -> Result<Option<Dir>> {
    let full = std::path::absolute(home).context(ACCESS)?;
    let mut anchor = PathBuf::new();
    let mut dir = None;
    for (i, part) in full.components().enumerate() {
        ensure!(i < 256, "{ACCESS}");
        match part {
            Component::Prefix(_) | Component::RootDir if dir.is_none() => anchor.push(part),
            Component::Normal(name) => {
                let parent = match dir.take() {
                    Some(dir) => dir,
                    None => Dir::open_ambient_dir(&anchor, ambient_authority()).context(ACCESS)?,
                };
                dir = Some(match parent.open_dir_nofollow(name) {
                    Ok(dir) => dir,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        if !create {
                            return Ok(None);
                        }
                        let mut builder = DirBuilder::new();
                        builder.mode(0o700);
                        match parent.create_dir_with(name, &builder) {
                            Ok(()) => (),
                            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
                            Err(err) => return Err(err).context(ACCESS),
                        }
                        parent.open_dir_nofollow(name).context(ACCESS)?
                    }
                    Err(err) => return Err(err).context(ACCESS),
                });
            }
            Component::CurDir => (),
            _ => bail!("{ACCESS}"),
        }
    }
    let dir = dir.context(ACCESS)?;
    let meta = dir.dir_metadata().context(ACCESS)?;
    ensure!(
        private(&meta, 0o700),
        "Pilsner home must be owned by this user and private for Hub credential storage"
    );
    Ok(Some(dir))
}

fn private(meta: &Metadata, permitted: u32) -> bool {
    // SAFETY: geteuid has no arguments and does not mutate process state.
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 & !permitted == 0
}

fn regular(file: &File) -> Result<Metadata> {
    let meta = file.metadata().context(ACCESS)?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && private(&meta, 0o600),
        "{ACCESS}"
    );
    Ok(meta)
}

fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .follow(FollowSymlinks::No)
        .custom_flags(libc::O_NONBLOCK)
        .mode(0o600);
    options
}

fn lock_file(dir: &Dir, name: &str) -> Result<std::fs::File> {
    let file = dir
        .open_with(name, options().write(true).create(true))
        .context(ACCESS)?;
    regular(&file)?;
    Ok(file.into_std())
}

pub fn lock(dir: &Dir, name: &str) -> Result<std::fs::File> {
    let file = lock_file(dir, name)?;
    file.lock().context(ACCESS)?;
    Ok(file)
}

#[doc(hidden)]
pub fn try_lock(dir: &Dir, name: &str) -> Result<std::fs::File> {
    let file = lock_file(dir, name)?;
    file.try_lock()
        .context("Another Hub worker registration change is in progress")?;
    Ok(file)
}

#[derive(PartialEq, Eq)]
pub(crate) struct FileVersion {
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

impl FileVersion {
    fn from(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

pub fn read(dir: &Dir, name: &str) -> Result<Option<Vec<u8>>> {
    Ok(read_version(dir, name)?.map(|(bytes, _)| bytes))
}

pub(crate) fn read_version(dir: &Dir, name: &str) -> Result<Option<(Vec<u8>, FileVersion)>> {
    let file = match dir.open_with(name, &options()) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).context(ACCESS),
    };
    let meta = regular(&file)?;
    ensure!(meta.len() <= LIMIT as u64, "{INVALID}");
    let version = FileVersion::from(&meta);
    let mut bytes = Vec::new();
    (&file)
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .context(ACCESS)?;
    ensure!(
        bytes.len() <= LIMIT && FileVersion::from(&regular(&file)?) == version,
        "{INVALID}"
    );
    Ok(Some((bytes, version)))
}
pub fn write(dir: &Dir, destination: &str, record: &impl serde::Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(record).map_err(|_| anyhow::anyhow!("{INVALID}"))?;
    ensure!(
        bytes.len() < LIMIT,
        "Stored Hub record exceeds the size limit"
    );
    let name = format!(".hub-credentials-{}.tmp", uuid::Uuid::new_v4().simple());
    let mut file = dir
        .open_with(&name, options().write(true).create_new(true))
        .context(ACCESS)?;
    let write = (|| -> Result<()> {
        file.write_all(&bytes).context(ACCESS)?;
        file.write_all(b"\n").context(ACCESS)?;
        file.sync_all().context(ACCESS)?;
        dir.rename(&name, dir, destination).context(ACCESS)?;
        dir.open(".").context(ACCESS)?.sync_all().context(ACCESS)
    })();
    if write.is_err() {
        let _ = dir.remove_file(&name);
    }
    write
}
