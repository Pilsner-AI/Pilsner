//! Bounded copy into a private sibling stage, then publish without replacing.
use anyhow::Result;
use std::path::{Path, PathBuf};

pub async fn duplicate_directory(root: &Path, path: &Path, blocked: &[PathBuf]) -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let (root, path, blocked) = (root.to_owned(), path.to_owned(), blocked.to_vec());
        tokio::task::spawn_blocking(move || linux::duplicate(&root, &path, &blocked, || Ok(())))
            .await?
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
    use sha2::{Digest, Sha256};
    use std::{
        collections::HashMap,
        ffi::{OsStr, OsString},
        io::{self, Read, Write},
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

    pub(super) fn duplicate(
        root: &Path,
        path: &Path,
        blocked: &[PathBuf],
        before_verify: impl FnOnce() -> Result<()>,
    ) -> Result<PathBuf> {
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
        let snapshot = copy_tree(&original, &stage.copy, &mut budget, 1)?;
        let snapshot_stat = snapshot.stat;
        before_verify()?;
        // Re-read at most the original byte and entry budgets, regardless of
        // how many destination names collide.
        snapshot.verify(&original)?;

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
                    && unchanged(&snapshot_stat, &fs::fstat(&live_source)?),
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
            && before.st_mode == after.st_mode
            && before.st_nlink == after.st_nlink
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

    struct Tree {
        stat: Stat,
        entries: HashMap<OsString, Node>,
    }

    enum Node {
        Directory(Tree),
        File(Stat, [u8; 32]),
    }

    impl Tree {
        fn verify(mut self, source: &OwnedFd) -> Result<()> {
            ensure!(
                unchanged(&self.stat, &fs::fstat(source)?),
                "source folder changed during copy"
            );
            for entry in Dir::read_from(source)? {
                let entry = entry?;
                let bytes = entry.file_name().to_bytes();
                if matches!(bytes, b"." | b"..") {
                    continue;
                }
                let name = OsStr::from_bytes(bytes);
                let expected = self
                    .entries
                    .remove(name)
                    .context("source folder changed during copy")?;
                let node = open_node(source, name)?;
                match expected {
                    Node::Directory(tree) => {
                        let stat = tree.stat;
                        tree.verify(&open_dir(&node, Path::new("."))?)?;
                        ensure!(
                            unchanged(&stat, &fs::statat(source, name, AtFlags::SYMLINK_NOFOLLOW)?),
                            "source folder changed during copy"
                        );
                    }
                    Node::File(stat, digest) => {
                        let file = open_file(&node, &stat)?;
                        ensure!(
                            digest_file(file, io::sink(), u64::try_from(stat.st_size)?)? == digest,
                            "source file contents changed during copy"
                        );
                        ensure!(
                            unchanged(&stat, &fs::fstat(&node)?)
                                && unchanged(
                                    &stat,
                                    &fs::statat(source, name, AtFlags::SYMLINK_NOFOLLOW)?,
                                ),
                            "source file changed during copy"
                        );
                    }
                }
            }
            ensure!(
                self.entries.is_empty() && unchanged(&self.stat, &fs::fstat(source)?),
                "source folder changed during copy"
            );
            Ok(())
        }
    }

    // Classify a pinned entry before opening it for data. A replacement
    // device or FIFO is never opened for I/O.
    fn open_node(source: &OwnedFd, name: &OsStr) -> rustix::io::Result<OwnedFd> {
        fs::openat2(
            source,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            RESOLVE_TREE,
        )
    }

    fn copy_tree(
        source: &OwnedFd,
        dest: &OwnedFd,
        budget: &mut Budget,
        depth: usize,
    ) -> Result<Tree> {
        ensure!(depth <= MAX_DEPTH, "folder exceeds copy depth");
        let before = fs::fstat(source)?;
        let mut entries = HashMap::new();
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

            let node = open_node(source, name)?;
            let stat = fs::fstat(&node)?;
            let copied = match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory => {
                    fs::mkdirat(dest, name, Mode::RWXU)?;
                    let target = open_dir(dest, Path::new(name))?;
                    let directory = open_dir(&node, Path::new("."))?;
                    Node::Directory(copy_tree(&directory, &target, budget, depth + 1)?)
                }
                FileType::RegularFile => {
                    Node::File(stat, copy_file(&node, &stat, dest, name, budget)?)
                }
                _ => bail!("folder contains a link or unsupported file type"),
            };
            ensure!(
                entries.insert(name.to_owned(), copied).is_none(),
                "source folder changed during copy"
            );
        }
        ensure!(
            unchanged(&before, &fs::fstat(source)?),
            "source folder changed during copy"
        );
        Ok(Tree {
            stat: before,
            entries,
        })
    }

    fn open_file(node: &OwnedFd, stat: &Stat) -> Result<std::fs::File> {
        ensure!(
            unchanged(stat, &fs::fstat(node)?),
            "source file changed during copy"
        );
        let pid_fd = format!("/proc/self/fd/{}", node.as_raw_fd());
        let source = fs::open(pid_fd, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?;
        ensure!(
            unchanged(stat, &fs::fstat(&source)?),
            "source file changed during copy"
        );
        Ok(source.into())
    }

    fn digest_file(data: impl Read, mut output: impl Write, size: u64) -> Result<[u8; 32]> {
        let mut data = data.take(size + 1);
        let mut digest = Sha256::new();
        let mut buffer = [0; 16 * 1024];
        loop {
            let count = match data.read(&mut buffer) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if count == 0 {
                break;
            }
            ensure!(data.limit() != 0, "source file grew during copy");
            output.write_all(&buffer[..count])?;
            digest.update(&buffer[..count]);
        }
        ensure!(data.limit() == 1, "source file shrank during copy");
        Ok(digest.finalize().into())
    }

    fn copy_file(
        node: &OwnedFd,
        stat: &Stat,
        dest: &OwnedFd,
        name: &OsStr,
        budget: &mut Budget,
    ) -> Result<[u8; 32]> {
        ensure!(stat.st_nlink == 1, "folder contains a hard-linked file");
        let size = u64::try_from(stat.st_size)?;
        ensure!(
            size <= MAX_BYTES - budget.bytes,
            "folder exceeds copy byte limit"
        );
        let source = open_file(node, stat)?;
        let target = fs::openat(
            dest,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        let mut output = std::fs::File::from(target);
        let digest = digest_file(source, &mut output, size)?;
        ensure!(
            unchanged(stat, &fs::fstat(node)?),
            "source file changed during copy"
        );
        budget.bytes += size;
        fs::fchmod(
            &output,
            Mode::RUSR | Mode::WUSR | Mode::from_bits_truncate(stat.st_mode & 0o111),
        )?;
        Ok(digest)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::fs as disk;

        #[test]
        fn change_after_copy_prevents_publication_and_cleans_stage() -> Result<()> {
            let temp = tempfile::tempdir()?;
            let root = temp.path().canonicalize()?;
            let source = root.join("source");
            disk::create_dir_all(source.join("nested"))?;
            let edited = source.join("nested/entry");
            disk::write(&edited, b"old")?;
            let time = disk::metadata(&edited)?.modified()?;
            let failure = duplicate(&root, Path::new("source"), &[], || {
                disk::write(&edited, b"new")?;
                disk::File::open(&edited)?.set_times(disk::FileTimes::new().set_modified(time))?;
                Ok(())
            });
            assert!(failure.is_err());
            assert_eq!(disk::read(edited)?, b"new");
            assert_eq!(
                disk::read_dir(&root)?.count(),
                1,
                "copy or staging directory leaked"
            );
            Ok(())
        }

        #[test]
        fn digest_catches_same_size_changes_when_metadata_matches() -> Result<()> {
            let temp = tempfile::tempdir()?;
            let root = temp.path().canonicalize()?;
            disk::create_dir(root.join("source"))?;
            let name = OsStr::new("entry");
            let path = root.join("source").join(name);
            disk::write(&path, b"old")?;
            let root_fd = open_root(&root)?;
            let source = open_dir(&root_fd, Path::new("source"))?;
            let stage = Stage::new(&root_fd)?;
            let mut snapshot = copy_tree(&source, &stage.copy, &mut Budget::default(), 1)?;
            disk::write(path, b"new")?;
            let Some(Node::File(stat, _)) = snapshot.entries.get_mut(name) else {
                bail!("missing fixture file stamp");
            };
            // Simulate a filesystem where timestamps did not record the write.
            *stat = fs::fstat(open_node(&source, name)?)?;
            let error = snapshot.verify(&source).unwrap_err();
            assert_eq!(
                error.to_string(),
                "source file contents changed during copy"
            );
            Ok(())
        }
    }
}
