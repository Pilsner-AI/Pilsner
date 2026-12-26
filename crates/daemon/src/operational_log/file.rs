//! Descriptor-relative rotation for the standalone host's private log.
use crate::{
    config_home::Home,
    log_settings::{MAX_FILES, Resolved},
};
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{self, AtFlags, FileType, Mode, OFlags},
    io::Errno,
};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::Write,
    os::fd::OwnedFd,
    path::Path,
};

pub(super) struct Rotating {
    directory: OwnedFd,
    name: OsString,
    file: File,
    size: u64,
    limit: u64,
    generations: u8,
    owner: u32,
}

pub(super) fn preflight(home: &Path, settings: &Resolved) -> Result<()> {
    let Some(home) = Home::open(home)? else {
        return Ok(());
    };
    let path = &settings.file_path;
    let Some(directory) =
        home.log_directory(path.parent().context("missing log directory")?, false)?
    else {
        return Ok(());
    };
    let owner = fs::fstat(&directory)?.st_uid;
    let name = path.file_name().context("missing log filename")?;
    exists(&directory, name, owner, false)?;
    validate_archives(&directory, name, owner)
}

fn archive(name: &OsStr, index: u8) -> OsString {
    let mut name = name.to_owned();
    name.push(format!(".{index}"));
    name
}

fn validate_archives(directory: &OwnedFd, name: &OsStr, owner: u32) -> Result<()> {
    for index in 1..=MAX_FILES {
        exists(directory, &archive(name, index), owner, true)?;
    }
    Ok(())
}

impl Rotating {
    pub(super) fn open(home: &Path, settings: &Resolved) -> Result<Self> {
        let path = &settings.file_path;
        let directory = Home::open(home)?
            .context("missing Pilsner home")?
            .log_directory(path.parent().context("missing log directory")?, true)?
            .context("missing daemon log directory")?;
        let name = path.file_name().context("missing log filename")?.to_owned();
        let owner = fs::fstat(&directory)?.st_uid;
        validate_archives(&directory, &name, owner)?;
        let file = open_file(&directory, &name, owner)?;
        let size = file.metadata()?.len();
        let this = Self {
            directory,
            name,
            file,
            size,
            limit: settings.max_size,
            generations: settings.max_files,
            owner,
        };
        // Retention changes also apply to archives made by a previous worker.
        for index in (this.generations + 1)..=MAX_FILES {
            let archive = this.archive(index);
            if exists(&this.directory, &archive, owner, true)? {
                fs::unlinkat(&this.directory, &archive, AtFlags::empty())?;
            }
        }
        Ok(this)
    }

    pub(super) fn append(&mut self, record: &[u8]) -> Result<()> {
        let amount = record.len() as u64;
        if self.size != 0 && self.size.saturating_add(amount) > self.limit {
            self.rotate()?;
        }
        self.file.write_all(record)?;
        self.size += amount;
        Ok(())
    }

    fn archive(&self, index: u8) -> OsString {
        archive(&self.name, index)
    }

    fn rotate(&mut self) -> Result<()> {
        for index in 1..=self.generations {
            exists(&self.directory, &self.archive(index), self.owner, true)?;
        }
        ensure!(exists(&self.directory, &self.name, self.owner, true)?);
        let last = self.archive(self.generations);
        match fs::unlinkat(&self.directory, &last, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => (),
            Err(error) => return Err(error.into()),
        }
        for index in (1..self.generations).rev() {
            match fs::renameat(
                &self.directory,
                &self.archive(index),
                &self.directory,
                &self.archive(index + 1),
            ) {
                Ok(()) | Err(Errno::NOENT) => (),
                Err(error) => return Err(error.into()),
            }
        }
        fs::renameat(
            &self.directory,
            &self.name,
            &self.directory,
            &self.archive(1),
        )?;
        self.file = open_file(&self.directory, &self.name, self.owner)?;
        self.size = 0;
        Ok(())
    }
}

fn validate(stat: &fs::Stat, owner: u32, private: bool) -> Result<()> {
    ensure!(
        FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
            && stat.st_nlink == 1
            && stat.st_uid == owner
            && (!private || stat.st_mode & 0o777 == 0o600),
        "unsafe daemon log file"
    );
    Ok(())
}

fn exists(dir: &OwnedFd, name: &OsStr, owner: u32, private: bool) -> Result<bool> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            validate(&stat, owner, private)?;
            Ok(true)
        }
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn open_file(dir: &OwnedFd, name: &OsStr, owner: u32) -> Result<File> {
    exists(dir, name, owner, false)?;
    let mode = Mode::RUSR | Mode::WUSR;
    let file = fs::openat(
        dir,
        name,
        OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::APPEND
            | OFlags::NOFOLLOW
            | OFlags::CLOEXEC
            | OFlags::NONBLOCK,
        mode,
    )?;
    let stat = fs::fstat(&file)?;
    validate(&stat, owner, false)?;
    if stat.st_mode & 0o777 != 0o600 {
        fs::fchmod(&file, mode)?;
    }
    Ok(File::from(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_settings::LogSettings;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn rejects_unsafe_rotation_family_and_never_changes_the_target() -> Result<()> {
        let base = tempfile::tempdir()?;
        let home = base.path().join("home");
        crate::init_home(&home)?;
        let log = home.join("logs/daemon.log");
        let archive = home.join("logs/daemon.log.2");
        let target = base.path().join("sensitive");
        fs::write(&target, b"private")?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600))?;
        let settings = LogSettings::default().resolve_with(&home, |_| Ok(None))?;
        symlink(&target, &archive)?;
        assert!(preflight(&home, &settings).is_err());
        assert!(Rotating::open(&home, &settings).is_err());
        assert!(!log.exists());
        fs::remove_file(archive)?;
        fs::hard_link(&target, &log)?;
        assert!(preflight(&home, &settings).is_err());
        assert!(Rotating::open(&home, &settings).is_err());
        assert_eq!(fs::read(target)?, b"private");
        Ok(())
    }
}
