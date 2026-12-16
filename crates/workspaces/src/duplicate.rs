//! Bounded copy into a private sibling stage, then publish without replacing.
use anyhow::Result;
use std::path::{Path, PathBuf};

pub async fn duplicate_directory(root: &Path, path: &Path, blocked: &[PathBuf]) -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let (root, path, blocked) = (root.to_owned(), path.to_owned(), blocked.to_vec());
        tokio::task::spawn_blocking(move || linux::duplicate(&root, &path, &blocked)).await?
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, path, blocked);
        anyhow::bail!("Folder duplication is unavailable on this platform")
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use anyhow::{Context, Result, bail, ensure};
    use cap_std::fs::Dir as CapDir;
    use rustix::{
        fd::{AsRawFd, OwnedFd},
        fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, Stat},
        io::Errno,
    };
    use std::{
        ffi::OsStr,
        io::{self, Read},
        os::unix::ffi::OsStrExt,
        path::{Component, Path, PathBuf},
    };

    const MAX_DEPTH: usize = 32;
    const MAX_ENTRIES: usize = 10_000;
    const MAX_BYTES: u64 = 128 * 1024 * 1024;
    const NAME_ATTEMPTS: usize = 1000;
    const DIR_FLAGS: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);
    const RESOLVE_TREE: ResolveFlags = ResolveFlags::BENEATH
        .union(ResolveFlags::NO_SYMLINKS)
        .union(ResolveFlags::NO_XDEV);

    pub(super) fn duplicate(root: &Path, path: &Path, blocked: &[PathBuf]) -> Result<PathBuf> {
        ensure!(root.is_absolute(), "workspace root must be absolute");
        let source = crate::relative(path, false)?;
        ensure!(
            source.components().count() <= MAX_DEPTH,
            "folder path exceeds copy depth"
        );
        let parent_path = source.parent().context("folder requires a parent")?;
        let leaf = source.file_name().context("folder requires a name")?;
        let blocked = Blocked::new(root, blocked)?;
        blocked.check(&source)?;
        let root_dir = open_root(root).context("open workspace without following links")?;
        let parent = open_dir(&root_dir, parent_path).context("open folder parent")?;
        let original = open_dir(&parent, Path::new(leaf)).context("source must be a directory")?;
        let stage = Stage::new(&parent)?;
        let mut budget = Budget::default();
        copy_tree(&original, &stage.copy, &mut budget, 1)?;

        // Reopen the paths and compare identities before using the pinned
        // parent, so a move observed during the copy is a failure.
        for i in 1..=NAME_ATTEMPTS {
            let mut name = leaf.to_owned();
            name.push(if i == 1 {
                " copy".to_owned()
            } else {
                format!(" copy {i}")
            });
            let candidate = parent_path.join(&name);
            if blocked.overlaps(&candidate) {
                continue;
            }
            let live_root = open_root(root)?;
            let live_parent = open_dir(&live_root, parent_path)?;
            let live_source = open_dir(&live_parent, Path::new(leaf))?;
            ensure!(
                same(&fs::fstat(&root_dir)?, &fs::fstat(&live_root)?)
                    && same(&fs::fstat(&parent)?, &fs::fstat(&live_parent)?)
                    && same(&fs::fstat(&original)?, &fs::fstat(&live_source)?),
                "workspace folder changed during copy"
            );
            stage.verify()?;
            match fs::renameat_with(
                &stage.directory,
                "copy",
                &parent,
                &name,
                RenameFlags::NOREPLACE,
            ) {
                Ok(()) => return Ok(candidate),
                Err(Errno::EXIST | Errno::NOTEMPTY) => continue,
                Err(error) => return Err(error).context("publish folder duplicate"),
            }
        }
        bail!("no available name for folder duplicate")
    }

    fn open_root(path: &Path) -> rustix::io::Result<OwnedFd> {
        fs::openat2(
            fs::CWD,
            path,
            DIR_FLAGS,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
    }

    fn open_dir(parent: &OwnedFd, name: &Path) -> rustix::io::Result<OwnedFd> {
        let name = if name.as_os_str().is_empty() {
            Path::new(".")
        } else {
            name
        };
        fs::openat2(parent, name, DIR_FLAGS, Mode::empty(), RESOLVE_TREE)
    }

    struct Blocked(Vec<PathBuf>);

    impl Blocked {
        fn new(root: &Path, paths: &[PathBuf]) -> Result<Self> {
            let root = clean(root)?;
            let mut blockers = Vec::new();
            for path in paths {
                let path = clean(path)?;
                if path.is_absolute() {
                    if root.starts_with(&path) {
                        bail!("folder overlaps a protected workspace path");
                    }
                    if let Ok(relative) = path.strip_prefix(&root) {
                        blockers.push(relative.to_owned());
                    }
                } else {
                    blockers.push(path);
                }
            }
            Ok(Self(blockers))
        }

        fn check(&self, candidate: &Path) -> Result<()> {
            ensure!(
                !self.overlaps(candidate),
                "folder overlaps a protected workspace path"
            );
            Ok(())
        }

        fn overlaps(&self, candidate: &Path) -> bool {
            self.0
                .iter()
                .any(|part| candidate.starts_with(part) || part.starts_with(candidate))
        }
    }

    fn clean(path: &Path) -> Result<PathBuf> {
        let mut result = PathBuf::new();
        for component in path.components() {
            match component {
                Component::RootDir | Component::Normal(_) => result.push(component.as_os_str()),
                Component::CurDir => {}
                _ => bail!("invalid protected or workspace path"),
            }
        }
        Ok(result)
    }

    fn same(a: &Stat, b: &Stat) -> bool {
        a.st_ino == b.st_ino && a.st_dev == b.st_dev
    }

    fn unchanged(before: &Stat, after: &Stat) -> bool {
        same(before, after)
            && before.st_size == after.st_size
            && before.st_mtime == after.st_mtime
            && before.st_mtime_nsec == after.st_mtime_nsec
            && before.st_ctime == after.st_ctime
            && before.st_ctime_nsec == after.st_ctime_nsec
    }

    struct Stage<'a> {
        parent: &'a OwnedFd,
        name: String,
        directory: OwnedFd,
        copy: OwnedFd,
    }

    impl<'a> Stage<'a> {
        fn new(parent: &'a OwnedFd) -> Result<Self> {
            let name = format!(".pilsner-copy-{}", uuid::Uuid::new_v4().simple());
            fs::mkdirat(parent, name.as_str(), Mode::RWXU)?;
            let directory = match open_dir(parent, Path::new(&name)) {
                Ok(directory) => directory,
                Err(error) => {
                    let _ = fs::unlinkat(parent, name.as_str(), AtFlags::REMOVEDIR);
                    return Err(error).context("open private copy stage");
                }
            };
            let copy = (|| -> rustix::io::Result<OwnedFd> {
                fs::mkdirat(&directory, "copy", Mode::RWXU)?;
                open_dir(&directory, Path::new("copy"))
            })();
            match copy {
                Ok(copy) => Ok(Self {
                    parent,
                    name,
                    directory,
                    copy,
                }),
                Err(error) => {
                    remove_stage(parent, &name, &directory);
                    Err(error).context("create private copy stage")
                }
            }
        }

        fn verify(&self) -> Result<()> {
            let named = fs::statat(self.parent, self.name.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
            let inner = fs::statat(&self.directory, "copy", AtFlags::SYMLINK_NOFOLLOW)?;
            ensure!(
                same(&named, &fs::fstat(&self.directory)?) && same(&inner, &fs::fstat(&self.copy)?),
                "folder copy stage changed"
            );
            Ok(())
        }
    }

    impl Drop for Stage<'_> {
        fn drop(&mut self) {
            remove_stage(self.parent, &self.name, &self.directory);
        }
    }

    fn remove_stage(parent: &OwnedFd, name: &str, directory: &OwnedFd) {
        if let (Ok(named), Ok(pinned)) = (
            fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW),
            fs::fstat(directory),
        ) && same(&named, &pinned)
            && let Ok(owned) = directory.try_clone()
        {
            let _ = CapDir::from_std_file(owned.into()).remove_open_dir_all();
        }
    }

    #[derive(Default)]
    struct Budget {
        entries: usize,
        bytes: u64,
    }

    fn copy_tree(
        source: &OwnedFd,
        dest: &OwnedFd,
        budget: &mut Budget,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, "folder exceeds copy depth");
        let before = fs::fstat(source)?;
        for entry in Dir::read_from(source)? {
            let entry = entry?;
            let bytes = entry.file_name().to_bytes();
            if matches!(bytes, b"." | b"..") {
                continue;
            }
            budget.entries += 1;
            ensure!(
                budget.entries <= MAX_ENTRIES,
                "folder exceeds copy entry limit"
            );
            let name = OsStr::from_bytes(bytes);
            crate::relative(Path::new(name), false)?;

            // Classify a pinned entry before opening it for data. No device or
            // FIFO is ever opened for I/O, even if it replaced a regular file.
            let node = fs::openat2(
                source,
                name,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
                RESOLVE_TREE,
            )?;
            let stat = fs::fstat(&node)?;
            match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory => {
                    fs::mkdirat(dest, name, Mode::RWXU)?;
                    let target = open_dir(dest, Path::new(name))?;
                    let directory = open_dir(&node, Path::new("."))?;
                    copy_tree(&directory, &target, budget, depth + 1)?;
                }
                FileType::RegularFile => copy_file(&node, &stat, dest, name, budget)?,
                _ => bail!("folder contains a link or unsupported file type"),
            }
        }
        ensure!(
            unchanged(&before, &fs::fstat(source)?),
            "source folder changed during copy"
        );
        Ok(())
    }

    fn copy_file(
        node: &OwnedFd,
        stat: &Stat,
        dest: &OwnedFd,
        name: &OsStr,
        budget: &mut Budget,
    ) -> Result<()> {
        ensure!(stat.st_nlink == 1, "folder contains a hard-linked file");
        let remaining = MAX_BYTES - budget.bytes;
        ensure!(
            u64::try_from(stat.st_size)? <= remaining,
            "folder exceeds copy byte limit"
        );
        let pid_fd = format!("/proc/self/fd/{}", node.as_raw_fd());
        let source = fs::open(pid_fd, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?;
        ensure!(
            unchanged(stat, &fs::fstat(&source)?),
            "source file changed during copy"
        );
        let target = fs::openat(
            dest,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        let mut data = std::fs::File::from(source).take(remaining + 1);
        let mut output = std::fs::File::from(target);
        let bytes = io::copy(&mut data, &mut output)?;
        ensure!(bytes <= remaining, "folder exceeds copy byte limit");
        ensure!(
            unchanged(stat, &fs::fstat(node)?),
            "source file changed during copy"
        );
        budget.bytes += bytes;
        fs::fchmod(
            &output,
            Mode::RUSR | Mode::WUSR | Mode::from_bits_truncate(stat.st_mode & 0o111),
        )?;
        Ok(())
    }
}
