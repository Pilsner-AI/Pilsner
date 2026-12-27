//! The local config editor uses directory descriptors to avoid following symlinks.
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    fs::{self, AtFlags, Mode, OFlags},
    io::Errno,
};
use std::{
    fs::{File, TryLockError},
    io::{Read, Write},
    os::{fd::OwnedFd, unix::fs::MetadataExt},
    path::{Component, Path},
    thread,
    time::Duration,
};

const CONFIG: &str = "config.json";
const RESTART_RECOVERY: &str = "restart-recovery.json";
const TAILSCALE: &str = "tailscale.json";
pub(crate) const DRAIN: &str = "terminal-drain.json";
#[cfg(target_os = "linux")]
const SKILLS: &str = "skills.json";
const MAX_CONFIG: u64 = 1024 * 1024;
const MAX_RUNTIME: u64 = 8192;
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
const DIRECTORY: OFlags = READ.union(OFlags::DIRECTORY);

pub struct Home(OwnedFd);

/// Release this edit when its owner finishes, even if a concurrent child
/// process still holds a duplicate of the open file description before exec.
#[must_use]
pub struct ConfigLock(File);

impl Drop for ConfigLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Home {
    /// An offline maintenance pass must not create a new host or a second lock inode.
    pub(super) fn maintenance_lock(&self) -> Result<File> {
        ensure_private(&self.0)?;
        let runtime = self.runtime()?.context("missing host runtime")?;
        let lock = regular_file(&runtime.0, "host.lock", false)?.context("missing host lock")?;
        let meta = lock.metadata()?;
        ensure!(
            meta.nlink() == 1 && meta.uid() == fs::fstat(&self.0)?.st_uid,
            "invalid host lock"
        );
        lock.try_lock()
            .context("stop the daemon before inspecting uploads")?;
        Ok(lock)
    }

    pub fn open(path: &Path) -> Result<Option<Self>> {
        ensure!(
            path.parent().is_some() && !path.ends_with(".paseo"),
            "invalid Pilsner home"
        );
        Ok(open_directory(path)?.map(Self))
    }

    pub fn lock(&self) -> Result<ConfigLock> {
        ensure_private(&self.0)?;
        let lock = File::from(fs::openat(
            &self.0,
            "config.lock",
            OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::CREATE,
            Mode::RUSR | Mode::WUSR,
        )?);
        let meta = lock.metadata()?;
        ensure!(
            meta.is_file()
                && meta.nlink() == 1
                && meta.mode() & 0o077 == 0
                && meta.uid() == File::from(self.0.try_clone()?).metadata()?.uid(),
            "invalid configuration lock file"
        );
        for attempt in 0..10 {
            match lock.try_lock() {
                Ok(()) => return Ok(ConfigLock(lock)),
                Err(TryLockError::WouldBlock) if attempt < 9 => {
                    // A short handoff window is common when a daemon reload and
                    // an owner edit finish together. Preserve the conflict
                    // error after a bounded wait instead of racing the lock.
                    thread::sleep(Duration::from_millis(5));
                }
                Err(TryLockError::WouldBlock) => {
                    bail!("Another process is editing this configuration.")
                }
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        unreachable!("configuration lock loop returns on every attempt")
    }

    pub fn read(&self) -> Result<Option<Vec<u8>>> {
        read(&self.0, CONFIG, MAX_CONFIG, false)
    }

    /// Called under the config lock, after any user input has been parsed.
    pub fn replace(&self, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() as u64 <= MAX_CONFIG,
            "configuration exceeds the size limit"
        );
        super::config::validate_edit(bytes)
            .map_err(|_| anyhow::anyhow!("The resulting config.json is invalid."))?;
        self.publish(CONFIG, bytes)
    }

    pub(super) fn read_restart_recovery(&self) -> Result<Option<Vec<u8>>> {
        ensure_private(&self.0)?;
        read(&self.0, RESTART_RECOVERY, MAX_RUNTIME, true)
    }

    pub(super) fn replace_restart_recovery(&self, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() as u64 <= MAX_RUNTIME,
            "restart recovery settings too large"
        );
        self.publish(RESTART_RECOVERY, bytes)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn read_skills(&self) -> Result<Option<Vec<u8>>> {
        ensure_private(&self.0)?;
        read(&self.0, SKILLS, MAX_RUNTIME, true)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn replace_skills(&self, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() as u64 <= MAX_RUNTIME,
            "skill settings too large"
        );
        self.publish(SKILLS, bytes)
    }

    fn publish(&self, destination: &str, bytes: &[u8]) -> Result<()> {
        publish(&self.0, destination, bytes)
    }

    /// Open an owner-private subtree without walking through symlinks.
    pub(super) fn log_directory(&self, path: &Path, create: bool) -> Result<Option<OwnedFd>> {
        ensure_private(&self.0)?;
        let owner = fs::fstat(&self.0)?.st_uid;
        let mut dir = self.0.try_clone()?;
        for part in path.components() {
            let Component::Normal(part) = part else {
                bail!("invalid log directory");
            };
            dir = match fs::openat(&dir, part, DIRECTORY, Mode::empty()) {
                Ok(next) => next,
                Err(Errno::NOENT) if !create => return Ok(None),
                Err(Errno::NOENT) => {
                    match fs::mkdirat(&dir, part, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                        Ok(()) | Err(Errno::EXIST) => (),
                        Err(error) => return Err(error.into()),
                    }
                    fs::openat(&dir, part, DIRECTORY, Mode::empty())?
                }
                Err(error) => return Err(error.into()),
            };
            ensure_private(&dir)?;
            ensure!(
                fs::fstat(&dir)?.st_uid == owner,
                "invalid log directory owner"
            );
        }
        Ok(Some(dir))
    }

    pub fn runtime(&self) -> Result<Option<Runtime>> {
        let dir = match fs::openat(&self.0, "runtime", DIRECTORY, Mode::empty()) {
            Ok(dir) => dir,
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        ensure_private(&dir)?;
        Ok(Some(Runtime(dir)))
    }

    pub(crate) fn tailscale_enabled(&self) -> Result<bool> {
        ensure_private(&self.0)?;
        match read(&self.0, TAILSCALE, 16, true)? {
            None => Ok(false),
            Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
        }
    }

    pub(crate) fn set_tailscale_enabled(&self, enabled: bool) -> Result<()> {
        ensure_private(&self.0)?;
        self.publish(TAILSCALE, if enabled { b"true\n" } else { b"false\n" })
    }
}

fn publish(dir: &OwnedFd, destination: &str, bytes: &[u8]) -> Result<()> {
    let name = format!(".config-{}.tmp", uuid::Uuid::new_v4());
    let mut file = File::from(fs::openat(
        dir,
        name.as_str(),
        OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL,
        Mode::RUSR | Mode::WUSR,
    )?);
    let staged = (|| -> Result<()> {
        fs::fchmod(&file, Mode::RUSR | Mode::WUSR)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::renameat(dir, name.as_str(), dir, destination)?;
        Ok(())
    })();
    if staged.is_err() {
        let _ = fs::unlinkat(dir, name.as_str(), AtFlags::empty());
    }
    staged?;
    File::from(dir.try_clone()?)
        .sync_all()
        .context("Private state was saved, but could not be synced to disk.")
}

pub struct Runtime(OwnedFd);

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DrainReceipt {
    pub pid: u32,
    pub generation: String,
}

impl Runtime {
    pub(crate) fn directory(&self) -> Result<File> {
        Ok(File::from(self.0.try_clone()?))
    }

    pub(crate) fn pending_drain(&self) -> Result<Option<DrainReceipt>> {
        let Some(bytes) = read(&self.0, DRAIN, MAX_RUNTIME, true)? else {
            return Ok(None);
        };
        let value: DrainReceipt = serde_json::from_slice(&bytes)?;
        ensure!(
            value.pid > 0
                && value.generation.len() == 16
                && value.generation.bytes().all(|c| c.is_ascii_hexdigit())
        );
        Ok(Some(value))
    }

    pub(crate) fn begin_drain(&self, receipt: &DrainReceipt) -> Result<()> {
        match self.pending_drain()? {
            None => publish(&self.0, DRAIN, &serde_json::to_vec(receipt)?),
            Some(prior) => {
                ensure!(&prior == receipt, "unconfirmed previous worker");
                Ok(())
            }
        }
    }

    pub(crate) fn confirm_drain(&self, receipt: &DrainReceipt) -> Result<()> {
        ensure!(self.pending_drain()?.as_ref() == Some(receipt));
        fs::unlinkat(&self.0, DRAIN, AtFlags::empty())?;
        fs::fsync(&self.0)?;
        Ok(())
    }

    pub fn is_owned(&self) -> Result<bool> {
        let Some(lock) = regular_file(&self.0, "host.lock", false)? else {
            return Ok(false);
        };
        // An unlocked file may be left behind by a stopped daemon.
        match lock.try_lock_shared() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub fn endpoint(&self) -> Result<Option<super::Endpoint>> {
        read(&self.0, "endpoint.json", MAX_RUNTIME, true)?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into))
            .transpose()
    }

    pub fn credential(&self) -> Result<String> {
        let bytes = read(&self.0, "local-credential", MAX_RUNTIME, true)?
            .context("missing local credential")?;
        Ok(String::from_utf8(bytes)?)
    }
}

fn open_directory(path: &Path) -> Result<Option<OwnedFd>> {
    ensure!(path.is_absolute(), "directory must have an absolute path");
    let mut dir = fs::open("/", DIRECTORY, Mode::empty())?;
    for part in path.components() {
        match part {
            Component::Normal(part) => match fs::openat(&dir, part, DIRECTORY, Mode::empty()) {
                Ok(next) => dir = next,
                Err(Errno::NOENT) => return Ok(None),
                Err(error) => return Err(error.into()),
            },
            Component::RootDir => (),
            _ => bail!("invalid directory path"),
        }
    }
    Ok(Some(dir))
}

fn ensure_private(dir: &OwnedFd) -> Result<()> {
    ensure!(
        fs::fstat(dir)?.st_mode & 0o077 == 0,
        "The selected directory must be private (0700)."
    );
    Ok(())
}

fn regular_file(
    dir: &OwnedFd,
    name: impl AsRef<std::ffi::OsStr>,
    private: bool,
) -> Result<Option<File>> {
    let file = match fs::openat(dir, name.as_ref(), READ, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && (!private || (meta.nlink() == 1 && meta.mode() & 0o077 == 0)),
        "expected a regular file with the required permissions"
    );
    Ok(Some(file))
}

fn read(
    dir: &OwnedFd,
    name: impl AsRef<std::ffi::OsStr>,
    limit: u64,
    private: bool,
) -> Result<Option<Vec<u8>>> {
    let Some(file) = regular_file(dir, name, private)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "configuration file exceeds the size limit"
    );
    Ok(Some(bytes))
}

pub(super) fn validate_password_file(path: &Path) -> Result<()> {
    let dir = open_directory(path.parent().context("passwordFile must be absolute")?)?
        .context("passwordFile directory does not exist")?;
    let bytes = read(
        &dir,
        path.file_name().context("invalid passwordFile")?,
        MAX_RUNTIME,
        false,
    )?
    .context("passwordFile does not exist")?;
    ensure!(
        (12..=256).contains(&std::str::from_utf8(&bytes)?.trim_end().len()),
        "passwordFile must contain 12 to 256 bytes"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duplicate_descriptor_cannot_extend_or_end_a_later_edit() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("home");
        crate::init_home(&path)?;
        let home = Home::open(&path)?.unwrap();
        let first = home.lock()?;
        let inherited = first.0.try_clone()?;
        let contender = File::open(path.join("config.lock"))?;
        assert!(matches!(
            contender.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        drop(first);
        let second = home.lock()?;
        drop(inherited);
        assert!(matches!(
            contender.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        drop(second);
        contender.try_lock()?;
        Ok(())
    }
}
