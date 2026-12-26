//! Recoverable removal of a verified Linux workspace directory.
//!
//! A selected tree moves as a unit into a private host trash on the same
//! filesystem. The operation never follows links or crosses child mounts.

use anyhow::Result;
use std::path::{Path, PathBuf};

/// Remove a named directory strictly beneath `root`. `path` is relative to
/// the root; protected absolute paths outside the root are ignored. Relative
/// protected paths are resolved beneath the root, and overlaps are refused.
pub async fn trash_directory(
    root: &Path,
    path: &Path,
    blocked: &[PathBuf],
    home: &Path,
) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let (root, path, blocked, home) = (
            root.to_owned(),
            path.to_owned(),
            blocked.to_vec(),
            home.to_owned(),
        );
        tokio::task::spawn_blocking(move || {
            linux::trash(&root, &path, &blocked, &home, || {}, |_| {})
        })
        .await?
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, path, blocked, home);
        anyhow::bail!("guarded directory removal is available only on Linux");
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use anyhow::{Context, ensure};
    use rustix::{
        fd::{AsRawFd, OwnedFd},
        fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, Stat},
    };
    use sha2::{Digest, Sha256};
    use std::{
        ffi::OsString,
        io::{Read, Write},
        os::unix::ffi::OsStrExt,
        path::Component,
    };

    const PREFIX: &str = ".pilsner-remove-";
    const TREE: &str = "tree";
    const TRASH: &str = "workspace-trash";
    const RECEIPT: &str = "original.json";
    const MAX_DEPTH: usize = 32;
    const MAX_ENTRIES: usize = 10_000;
    const MAX_BYTES: u64 = 128 * 1024 * 1024;
    const OPEN_DIR: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);
    const BENEATH: ResolveFlags = ResolveFlags::BENEATH
        .union(ResolveFlags::NO_XDEV)
        .union(ResolveFlags::NO_SYMLINKS);

    #[derive(Debug, PartialEq, Eq)]
    struct Stamp {
        dev: u64,
        ino: u64,
        kind: FileType,
        mode: u32,
        links: u64,
        uid: u32,
        gid: u32,
        size: i64,
        modified: (i64, i64),
        changed: (i64, i64),
    }

    impl Stamp {
        #[allow(clippy::unnecessary_cast)] // stat field widths depend on the Linux target ABI.
        fn read(fd: &OwnedFd) -> Result<Self> {
            let Stat {
                st_dev,
                st_ino,
                st_mode,
                st_nlink,
                st_uid,
                st_gid,
                st_size,
                st_mtime,
                st_mtime_nsec,
                st_ctime,
                st_ctime_nsec,
                ..
            } = fs::fstat(fd)?;
            Ok(Self {
                dev: st_dev as u64,
                ino: st_ino as u64,
                kind: FileType::from_raw_mode(st_mode),
                mode: st_mode as u32,
                links: st_nlink as u64,
                uid: st_uid,
                gid: st_gid,
                size: st_size as i64,
                modified: (st_mtime as i64, st_mtime_nsec as i64),
                changed: (st_ctime as i64, st_ctime_nsec as i64),
            })
        }

        fn same_inode(&self, other: &Self) -> bool {
            (self.dev, self.ino, self.kind) == (other.dev, other.ino, other.kind)
        }

        fn after_move(&self, other: &Self) -> bool {
            self.same_inode(other)
                && (
                    self.mode,
                    self.links,
                    self.uid,
                    self.gid,
                    self.size,
                    self.modified,
                ) == (
                    other.mode,
                    other.links,
                    other.uid,
                    other.gid,
                    other.size,
                    other.modified,
                )
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Tree {
        stamp: Stamp,
        children: Vec<(OsString, Tree)>,
        digest: Option<[u8; 32]>,
    }

    #[derive(Default)]
    struct Budget {
        entries: usize,
        bytes: u64,
    }

    impl Budget {
        fn entry(&mut self) -> Result<()> {
            self.entries += 1;
            ensure!(
                self.entries <= MAX_ENTRIES,
                "directory exceeds removal entry limit"
            );
            Ok(())
        }

        fn file(&mut self, stamp: &Stamp) -> Result<()> {
            let size = u64::try_from(stamp.size)?;
            ensure!(
                size <= MAX_BYTES - self.bytes,
                "directory exceeds removal byte limit"
            );
            self.bytes += size;
            Ok(())
        }
    }

    pub(super) fn trash(
        root: &Path,
        path: &Path,
        blocked: &[PathBuf],
        home: &Path,
        before_move: impl FnOnce(),
        after_move: impl FnOnce(&str),
    ) -> Result<()> {
        ensure!(
            root.is_absolute() && !root.components().any(|c| c == Component::ParentDir),
            "invalid workspace root"
        );
        let path = crate::relative(path, false)?;
        ensure!(
            path.components().count() <= MAX_DEPTH,
            "directory path exceeds the depth limit"
        );
        for item in blocked {
            ensure!(
                !item.components().any(|c| c == Component::ParentDir),
                "invalid protected workspace path"
            );
            let relative = if item.is_absolute() {
                let Ok(relative) = item.strip_prefix(root) else {
                    continue;
                };
                relative
            } else {
                item
            };
            let relative: PathBuf = relative
                .components()
                .filter(|c| *c != Component::CurDir)
                .collect();
            ensure!(
                !path.starts_with(&relative) && !relative.starts_with(&path),
                "directory overlaps a protected workspace path"
            );
        }
        let (parent_path, name) = (path.parent().unwrap(), path.file_name().unwrap());
        for component in path.iter() {
            check_name(component)?;
        }
        let root_dir = open_root(root)?;
        let parent = open_dir(
            &root_dir,
            if parent_path.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent_path
            },
        )?;
        let source = open_dir(&parent, name)?;
        let planned = scan(&source, 1, &mut Budget::default())?;
        before_move();
        ensure!(
            scan(&source, 1, &mut Budget::default())? == planned,
            "directory changed before removal"
        );
        check_parent(root, &root_dir, parent_path, &parent)?;
        ensure!(
            Stamp::read(&open_dir(&parent, name)?)? == planned.stamp,
            "directory name changed before removal"
        );

        let trash_path = home.join(TRASH);
        ensure!(
            !trash_path.starts_with(root.join(&path)),
            "directory overlaps private workspace trash"
        );
        let home = open_root(home)?;
        match fs::mkdirat(&home, TRASH, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let trash = open_dir(&home, TRASH)?;
        let trash_stamp = private(&trash)?;
        ensure!(
            trash_stamp.dev == planned.stamp.dev,
            "Workspace trash is on a different filesystem; folder was kept"
        );
        let staged = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
        fs::mkdirat(&trash, staged.as_str(), Mode::RWXU)?;
        let staging = open_dir(&trash, staged.as_str())?;
        let staged_stamp = private(&staging)?;
        let isolate = || -> Result<()> {
            let receipt = fs::openat(
                &staging,
                RECEIPT,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?;
            let mut receipt = std::fs::File::from(receipt);
            serde_json::to_writer(
                &mut receipt,
                &serde_json::json!({"workspace":root,"path":path}),
            )?;
            receipt.write_all(b"\n")?;
            receipt.sync_all()?;
            fs::fsync(&staging)?;
            fs::fsync(&trash)?;
            check_parent(root, &root_dir, parent_path, &parent)?;
            ensure!(
                matches_inode(&home, TRASH, &trash_stamp)?
                    && matches_inode(&trash, staged.as_str(), &staged_stamp)?,
                "private staging moved"
            );
            ensure!(
                Stamp::read(&open_dir(&parent, name)?)? == planned.stamp,
                "directory changed before isolation"
            );
            match fs::renameat_with(&parent, name, &staging, TREE, RenameFlags::NOREPLACE) {
                Err(rustix::io::Errno::XDEV) => {
                    anyhow::bail!("Workspace trash is on a different filesystem; folder was kept")
                }
                result => result?,
            }
            Ok(())
        };
        if let Err(error) = isolate() {
            let _ = remove_staging(&trash, &staging, &staged, &staged_stamp);
            return Err(error);
        }
        after_move(&staged);
        let confirm = || -> Result<()> {
            check_parent(root, &root_dir, parent_path, &parent)?;
            ensure!(
                matches_inode(&home, TRASH, &trash_stamp)?
                    && matches_inode(&trash, staged.as_str(), &staged_stamp)?,
                "private staging moved"
            );
            let found = scan(&open_dir(&staging, TREE)?, 1, &mut Budget::default())?;
            ensure!(
                planned.stamp.after_move(&found.stamp) && planned.children == found.children,
                "directory changed during isolation"
            );
            fs::fsync(&staging)?;
            fs::fsync(&trash)?;
            fs::fsync(&parent)?;
            Ok(())
        };
        if let Err(error) = confirm() {
            if check_parent(root, &root_dir, parent_path, &parent).is_ok()
                && fs::renameat_with(&staging, TREE, &parent, name, RenameFlags::NOREPLACE).is_ok()
            {
                let _ = fs::fsync(&parent);
                let _ = remove_staging(&trash, &staging, &staged, &staged_stamp);
                return Err(error);
            }
            return Err(error).context(format!(
                "directory remains in private workspace trash {staged}"
            ));
        }
        Ok(())
    }

    fn private(fd: &OwnedFd) -> Result<Stamp> {
        let stamp = Stamp::read(fd)?;
        ensure!(
            stamp.uid == rustix::process::geteuid().as_raw() && stamp.mode & 0o777 == 0o700,
            "workspace trash is not private"
        );
        Ok(stamp)
    }

    fn open_root(root: &Path) -> Result<OwnedFd> {
        Ok(fs::openat2(
            fs::CWD,
            root,
            OPEN_DIR,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?)
    }

    fn open_dir(parent: &OwnedFd, path: impl rustix::path::Arg) -> Result<OwnedFd> {
        Ok(fs::openat2(parent, path, OPEN_DIR, Mode::empty(), BENEATH)?)
    }

    fn open_entry(parent: &OwnedFd, name: impl rustix::path::Arg) -> Result<OwnedFd> {
        Ok(fs::openat2(
            parent,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            BENEATH,
        )?)
    }

    fn check_name(name: &std::ffi::OsStr) -> Result<()> {
        ensure!(
            name.to_str()
                .is_some_and(|n| !crate::reserved_entry(n) && !n.contains([':', '\\'])),
            "directory includes reserved metadata"
        );
        Ok(())
    }

    fn check_parent(root: &Path, root_dir: &OwnedFd, path: &Path, parent: &OwnedFd) -> Result<()> {
        let current = open_root(root)?;
        ensure!(
            Stamp::read(root_dir)?.same_inode(&Stamp::read(&current)?),
            "workspace root changed"
        );
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        ensure!(
            Stamp::read(parent)?.same_inode(&Stamp::read(&open_dir(&current, path)?)?),
            "workspace parent changed"
        );
        Ok(())
    }

    fn scan(dir: &OwnedFd, depth: usize, budget: &mut Budget) -> Result<Tree> {
        ensure!(depth <= MAX_DEPTH, "directory exceeds removal depth limit");
        let stamp = Stamp::read(dir)?;
        let mut children = Vec::new();
        budget.entry()?;
        for entry in Dir::read_from(dir)? {
            let entry = entry?;
            let bytes = entry.file_name().to_bytes();
            if matches!(bytes, b"." | b"..") {
                continue;
            }
            let name = std::ffi::OsStr::from_bytes(bytes);
            check_name(name)?;
            let pinned = open_entry(dir, name)?;
            let meta = Stamp::read(&pinned)?;
            let child = match meta.kind {
                FileType::Directory => {
                    let fd = open_dir(dir, name)?;
                    let child = scan(&fd, depth + 1, budget)?;
                    ensure!(child.stamp == meta, "directory changed during inspection");
                    child
                }
                FileType::RegularFile if meta.links == 1 => {
                    budget.entry()?;
                    budget.file(&meta)?;
                    let digest = digest_file(&pinned, &meta)?;
                    Tree {
                        stamp: meta,
                        children: Vec::new(),
                        digest: Some(digest),
                    }
                }
                _ => anyhow::bail!("directory contains a link or special file"),
            };
            children.push((name.to_owned(), child));
        }
        ensure!(
            Stamp::read(dir)? == stamp,
            "directory changed during inspection"
        );
        children.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Ok(Tree {
            stamp,
            children,
            digest: None,
        })
    }

    fn digest_file(pinned: &OwnedFd, expected: &Stamp) -> Result<[u8; 32]> {
        ensure!(
            expected.kind == FileType::RegularFile && expected.links == 1,
            "directory contains a link or special file"
        );
        let mut remaining = u64::try_from(expected.size)?;
        ensure!(
            remaining <= MAX_BYTES,
            "directory exceeds removal byte limit"
        );
        // Open for reading only after classifying the O_PATH descriptor. The
        // workspace name cannot race this open into a device, FIFO, or link.
        let data = fs::open(
            format!("/proc/self/fd/{}", pinned.as_raw_fd()),
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        ensure!(
            Stamp::read(&data)? == *expected,
            "file changed during inspection"
        );
        let mut file = std::fs::File::from(data);
        let mut digest = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        while remaining > 0 {
            let n = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n])?;
            digest.update(&buffer[..n]);
            remaining -= n as u64;
        }
        ensure!(
            Stamp::read(pinned)? == *expected,
            "file changed during inspection"
        );
        Ok(digest.finalize().into())
    }

    fn matches_inode(dir: &OwnedFd, name: impl rustix::path::Arg, stamp: &Stamp) -> Result<bool> {
        Ok(stamp.same_inode(&Stamp::read(&open_entry(dir, name)?)?))
    }

    fn remove_staging(
        trash: &OwnedFd,
        staging: &OwnedFd,
        staged: &str,
        stamp: &Stamp,
    ) -> Result<()> {
        ensure!(
            matches_inode(trash, staged, stamp)?,
            "private staging was replaced"
        );
        match fs::unlinkat(staging, RECEIPT, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        fs::unlinkat(trash, staged, AtFlags::REMOVEDIR)?;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::fs;

        #[test]
        fn refuses_an_excessive_entry_count_without_creating_staging() -> Result<()> {
            let root = tempfile::tempdir()?;
            let path = root.path();
            let target = path.join("target");
            fs::create_dir(&target)?;
            for i in 0..MAX_ENTRIES {
                fs::write(target.join(i.to_string()), [])?;
            }
            let error = trash(path, Path::new("target"), &[], path, || {}, |_| {}).unwrap_err();
            assert!(error.to_string().contains("entry limit"));
            assert_eq!(fs::read_dir(&target)?.count(), MAX_ENTRIES);
            assert_eq!(fs::read_dir(path)?.count(), 1);
            Ok(())
        }

        #[test]
        fn insufficient_digest_budget_fails_before_isolation() -> Result<()> {
            let root = tempfile::tempdir()?;
            let target = root.path().join("target");
            fs::create_dir(&target)?;
            fs::File::create(target.join("large"))?.set_len(MAX_BYTES + 1)?;
            let error = trash(
                root.path(),
                Path::new("target"),
                &[],
                root.path(),
                || {},
                |_| {},
            )
            .unwrap_err();
            assert!(error.to_string().contains("byte limit"));
            assert_eq!(fs::metadata(target.join("large"))?.len(), MAX_BYTES + 1);
            assert_eq!(fs::read_dir(root.path())?.count(), 1);
            Ok(())
        }

        #[test]
        fn refuses_changed_tree_and_replaced_parent_before_mutation() -> Result<()> {
            let root = tempfile::tempdir()?;
            let path = root.path();
            fs::create_dir_all(path.join("parent/tree"))?;
            fs::write(path.join("parent/tree/file"), "first")?;
            let result = trash(
                path,
                Path::new("parent/tree"),
                &[],
                path,
                || fs::write(path.join("parent/tree/file"), "replaced").unwrap(),
                |_| {},
            );
            assert!(result.is_err());
            assert_eq!(
                fs::read_to_string(path.join("parent/tree/file"))?,
                "replaced"
            );
            let result = trash(
                path,
                Path::new("parent/tree"),
                &[],
                path,
                || {
                    fs::rename(path.join("parent"), path.join("moved")).unwrap();
                    fs::create_dir_all(path.join("parent/tree")).unwrap();
                },
                |_| {},
            );
            assert!(result.is_err());
            assert!(path.join("parent/tree").is_dir());
            assert_eq!(
                fs::read_to_string(path.join("moved/tree/file"))?,
                "replaced"
            );
            Ok(())
        }

        #[test]
        fn interrupted_isolation_preserves_data_and_never_clobbers_a_replacement() -> Result<()> {
            for reoccupied in [false, true] {
                let root = tempfile::tempdir()?;
                let path = root.path();
                fs::create_dir(path.join("target"))?;
                fs::write(path.join("target/file"), "old")?;
                let result = trash(
                    path,
                    Path::new("target"),
                    &[],
                    path,
                    || {},
                    |staged| {
                        fs::write(path.join(TRASH).join(staged).join("tree/file"), "new").unwrap();
                        if reoccupied {
                            fs::create_dir(path.join("target")).unwrap();
                            fs::write(path.join("target/keep"), "new target").unwrap();
                        }
                    },
                );
                let error = result.unwrap_err().to_string();
                if reoccupied {
                    let wrapper = fs::read_dir(path.join(TRASH))?
                        .filter_map(|entry| entry.ok())
                        .find(|entry| entry.file_name().to_string_lossy().starts_with(PREFIX))
                        .context("missing staged tree")?;
                    assert!(error.contains("private workspace trash"));
                    assert_eq!(fs::read_to_string(wrapper.path().join("tree/file"))?, "new");
                    assert_eq!(fs::read_to_string(path.join("target/keep"))?, "new target");
                } else {
                    assert_eq!(fs::read_dir(path.join(TRASH))?.count(), 0);
                    assert_eq!(fs::read_to_string(path.join("target/file"))?, "new");
                }
            }
            Ok(())
        }
    }
}
