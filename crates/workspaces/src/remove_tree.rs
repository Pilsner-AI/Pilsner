//! Guarded Linux directory removal for an authorized workspace root.
//!
//! The caller supplies an absolute root and all protected paths. The operation
//! never follows symbolic links or crosses a mount below root. It refuses
//! linked files, special files and Git metadata. Limits are 32 levels and
//! 10,000 entries, including the selected directory.
//!
//! An interruption can leave a private sibling named `.pilsner-remove-*`.
//! Inspect it with the workspace inactive before manually recovering remaining
//! files or deleting it. `tree` holds the remaining directory, and `entry`
//! may hold the file that was being checked. Retries never open or prune a
//! previous tombstone. Cancellation of the async caller does not stop work
//! already running on the blocking thread.

use anyhow::Result;
use std::path::{Path, PathBuf};

/// Remove a named directory strictly beneath `root`. `path` is relative to
/// the root; protected absolute paths outside the root are ignored. Relative
/// protected paths are resolved beneath the root, and overlaps are refused.
pub async fn remove_directory(root: &Path, path: &Path, blocked: &[PathBuf]) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let (root, path, blocked) = (root.to_owned(), path.to_owned(), blocked.to_vec());
        tokio::task::spawn_blocking(move || linux::remove(&root, &path, &blocked, || {}, |_| {}))
            .await?
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, path, blocked);
        anyhow::bail!("guarded directory removal is available only on Linux");
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use anyhow::{Context, ensure};
    use rustix::{
        fd::OwnedFd,
        fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, Stat},
    };
    use std::{ffi::OsString, os::unix::ffi::OsStrExt, path::Component};

    const PREFIX: &str = ".pilsner-remove-";
    const TREE: &str = "tree";
    const ENTRY: &str = "entry";
    const MAX_DEPTH: usize = 32;
    const MAX_ENTRIES: usize = 10_000;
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
    }

    pub(super) fn remove(
        root: &Path,
        path: &Path,
        blocked: &[PathBuf],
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
        let planned = scan(&source, 1, &mut 0)?;
        before_move();
        ensure!(
            scan(&source, 1, &mut 0)? == planned,
            "directory changed before removal"
        );
        check_parent(root, &root_dir, parent_path, &parent)?;
        ensure!(
            Stamp::read(&open_dir(&parent, name)?)? == planned.stamp,
            "directory name changed before removal"
        );

        let staged = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
        fs::mkdirat(&parent, staged.as_str(), Mode::RWXU)?;
        let staging = open_dir(&parent, staged.as_str())?;
        let staged_stamp = Stamp::read(&staging)?;
        ensure!(
            staged_stamp.uid == rustix::process::geteuid().as_raw()
                && staged_stamp.mode & 0o777 == 0o700,
            "directory removal staging is not private"
        );
        let isolate = || -> Result<()> {
            check_parent(root, &root_dir, parent_path, &parent)?;
            ensure!(
                matches_inode(&parent, staged.as_str(), &staged_stamp)?,
                "private staging moved"
            );
            ensure!(
                Stamp::read(&open_dir(&parent, name)?)? == planned.stamp,
                "directory changed before isolation"
            );
            fs::renameat_with(&parent, name, &staging, TREE, RenameFlags::NOREPLACE)?;
            Ok(())
        };
        if let Err(error) = isolate() {
            let _ = remove_staging(&parent, &staged, &staged_stamp);
            return Err(error);
        }
        after_move(&staged);
        let confirm = || -> Result<()> {
            check_parent(root, &root_dir, parent_path, &parent)?;
            ensure!(
                matches_inode(&parent, staged.as_str(), &staged_stamp)?,
                "private staging moved"
            );
            let found = scan(&open_dir(&staging, TREE)?, 1, &mut 0)?;
            ensure!(
                planned.stamp.after_move(&found.stamp) && planned.children == found.children,
                "directory changed during isolation"
            );
            fs::fsync(&staging)?;
            fs::fsync(&parent)?;
            Ok(())
        };
        if let Err(error) = confirm() {
            if check_parent(root, &root_dir, parent_path, &parent).is_ok()
                && fs::renameat_with(&staging, TREE, &parent, name, RenameFlags::NOREPLACE).is_ok()
            {
                let _ = remove_staging(&parent, &staged, &staged_stamp);
                return Err(error);
            }
            return Err(error).context(format!("directory remains in private staging {staged}"));
        }
        let clean = || -> Result<()> {
            ensure!(
                matches_inode(&parent, staged.as_str(), &staged_stamp)?,
                "private staging moved"
            );
            let isolated = open_dir(&staging, TREE)?;
            ensure!(
                planned.stamp.after_move(&Stamp::read(&isolated)?),
                "isolated directory changed"
            );
            erase(&isolated, &planned, &staging)?;
            ensure!(
                matches_inode(&staging, TREE, &planned.stamp)?,
                "isolated directory was replaced"
            );
            fs::unlinkat(&staging, TREE, AtFlags::REMOVEDIR)?;
            remove_staging(&parent, &staged, &staged_stamp)?;
            fs::fsync(&parent)?;
            Ok(())
        };
        clean().with_context(|| {
            format!("directory was isolated; inspect private staging {staged} if present")
        })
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
        let text = name.to_string_lossy();
        ensure!(
            !text
                .trim_end_matches(['.', ' '])
                .eq_ignore_ascii_case(".git")
                && !text.starts_with(PREFIX),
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

    fn scan(dir: &OwnedFd, depth: usize, count: &mut usize) -> Result<Tree> {
        ensure!(depth <= MAX_DEPTH, "directory exceeds removal depth limit");
        let stamp = Stamp::read(dir)?;
        let mut children = Vec::new();
        *count += 1;
        ensure!(
            *count <= MAX_ENTRIES,
            "directory exceeds removal entry limit"
        );
        for entry in Dir::read_from(dir)? {
            let entry = entry?;
            let bytes = entry.file_name().to_bytes();
            if matches!(bytes, b"." | b"..") {
                continue;
            }
            let name = std::ffi::OsStr::from_bytes(bytes);
            check_name(name)?;
            let meta = Stamp::read(&open_entry(dir, name)?)?;
            let child = match meta.kind {
                FileType::Directory => {
                    let fd = open_dir(dir, name)?;
                    let child = scan(&fd, depth + 1, count)?;
                    ensure!(child.stamp == meta, "directory changed during inspection");
                    child
                }
                FileType::RegularFile if meta.links == 1 => {
                    *count += 1;
                    ensure!(
                        *count <= MAX_ENTRIES,
                        "directory exceeds removal entry limit"
                    );
                    Tree {
                        stamp: meta,
                        children: Vec::new(),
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
        Ok(Tree { stamp, children })
    }

    fn matches_inode(dir: &OwnedFd, name: impl rustix::path::Arg, stamp: &Stamp) -> Result<bool> {
        Ok(stamp.same_inode(&Stamp::read(&open_entry(dir, name)?)?))
    }

    fn remove_staging(parent: &OwnedFd, staged: &str, stamp: &Stamp) -> Result<()> {
        ensure!(
            matches_inode(parent, staged, stamp)?,
            "private staging was replaced"
        );
        Ok(fs::unlinkat(parent, staged, AtFlags::REMOVEDIR)?)
    }

    fn erase(dir: &OwnedFd, tree: &Tree, staging: &OwnedFd) -> Result<()> {
        for (name, node) in &tree.children {
            let observed = Stamp::read(&open_entry(dir, name)?)?;
            ensure!(observed == node.stamp, "isolated entry changed");
            if node.stamp.kind == FileType::Directory {
                let child = open_dir(dir, name)?;
                ensure!(
                    Stamp::read(&child)? == observed,
                    "isolated directory changed"
                );
                erase(&child, node, staging)?;
                ensure!(
                    matches_inode(dir, name, &observed)?,
                    "isolated directory was replaced"
                );
                fs::unlinkat(dir, name, AtFlags::REMOVEDIR)?;
            } else {
                // A replacement racing the check is moved but never unlinked.
                fs::renameat_with(dir, name, staging, ENTRY, RenameFlags::NOREPLACE)?;
                if !observed.after_move(&Stamp::read(&open_entry(staging, ENTRY)?)?) {
                    let _ = fs::renameat_with(staging, ENTRY, dir, name, RenameFlags::NOREPLACE);
                    anyhow::bail!("isolated file was replaced");
                }
                fs::unlinkat(staging, ENTRY, AtFlags::empty())?;
            }
        }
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
            let error = remove(path, Path::new("target"), &[], || {}, |_| {}).unwrap_err();
            assert!(error.to_string().contains("entry limit"));
            assert_eq!(fs::read_dir(&target)?.count(), MAX_ENTRIES);
            assert_eq!(fs::read_dir(path)?.count(), 1);
            Ok(())
        }

        #[test]
        fn refuses_changed_tree_and_replaced_parent_before_mutation() -> Result<()> {
            let root = tempfile::tempdir()?;
            let path = root.path();
            fs::create_dir_all(path.join("parent/tree"))?;
            fs::write(path.join("parent/tree/file"), "first")?;
            let result = remove(
                path,
                Path::new("parent/tree"),
                &[],
                || fs::write(path.join("parent/tree/file"), "replaced").unwrap(),
                |_| {},
            );
            assert!(result.is_err());
            assert_eq!(
                fs::read_to_string(path.join("parent/tree/file"))?,
                "replaced"
            );
            let result = remove(
                path,
                Path::new("parent/tree"),
                &[],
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
                let result = remove(
                    path,
                    Path::new("target"),
                    &[],
                    || {},
                    |staged| {
                        fs::write(path.join(staged).join("tree/file"), "new").unwrap();
                        if reoccupied {
                            fs::create_dir(path.join("target")).unwrap();
                            fs::write(path.join("target/keep"), "new target").unwrap();
                        }
                    },
                );
                let error = result.unwrap_err().to_string();
                if reoccupied {
                    let wrapper = fs::read_dir(path)?
                        .filter_map(|entry| entry.ok())
                        .find(|entry| entry.file_name().to_string_lossy().starts_with(PREFIX))
                        .context("missing staged tree")?;
                    assert!(error.contains("private staging"));
                    assert_eq!(fs::read_to_string(wrapper.path().join("tree/file"))?, "new");
                    assert_eq!(fs::read_to_string(path.join("target/keep"))?, "new target");
                } else {
                    assert_eq!(fs::read_dir(path)?.count(), 1);
                    assert_eq!(fs::read_to_string(path.join("target/file"))?, "new");
                }
            }
            Ok(())
        }
    }
}
