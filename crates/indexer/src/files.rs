use anyhow::{Context, Result, ensure};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use ignore::{WalkBuilder, gitignore::GitignoreBuilder};
use std::{
    ffi::OsStr,
    io::Read,
    path::{Component, Path, PathBuf},
};

pub(crate) const FILE_BYTES: usize = 128 * 1024;
pub(crate) const MAX_ENTRIES: usize = 500_000;
pub(crate) const TEXT_BUDGET: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    File,
    Directory,
}

pub(crate) struct Row {
    pub path: String,
    pub kind: EntryKind,
    pub text: Option<String>,
}

pub(crate) struct Scope {
    pub root: PathBuf,
    pub excluded: Vec<PathBuf>,
    dir: Dir,
    identity: same_file::Handle,
}

impl Scope {
    pub fn new(path: &Path, excluded: &[PathBuf]) -> Result<Self> {
        ensure!(path.is_absolute(), "Workspace root must be absolute");
        let root = path.canonicalize().context("Resolve workspace root")?;
        ensure!(root.is_dir(), "Workspace root is not a directory");
        let excluded = excluded
            .iter()
            .map(|path| path.canonicalize().unwrap_or_else(|_| path.clone()))
            .collect::<Vec<_>>();
        ensure!(
            !excluded.iter().any(|path| root.starts_with(path)),
            "Workspace root is blocked"
        );
        let dir = Dir::open_ambient_dir(&root, ambient_authority())?;
        let identity = same_file::Handle::from_file(dir.try_clone()?.into_std_file())?;
        Ok(Self {
            root,
            excluded,
            dir,
            identity,
        })
    }

    pub fn verify(&self) -> Result<()> {
        ensure!(
            self.root.canonicalize()? == self.root
                && same_file::Handle::from_path(&self.root)? == self.identity,
            "Workspace root changed; remove and register it again"
        );
        Ok(())
    }

    pub fn allows(&self, path: &Path) -> bool {
        path.components().all(|part| matches!(part,Component::Normal(name)
            if ![".git",".pilsner",".paseo"].iter().any(|reserved| name.eq_ignore_ascii_case(reserved))))
            && !self.excluded.iter().any(|base| self.root.join(path).starts_with(base))
    }

    fn open_parent<'a>(&self, path: &'a Path) -> Result<(Dir, &'a OsStr)> {
        let mut parent = self.dir.try_clone()?;
        let name = path.file_name().context("Missing workspace entry name")?;
        for component in path
            .parent()
            .context("Missing workspace entry parent")?
            .components()
        {
            parent = parent.open_dir_nofollow(component)?;
        }
        // Name borrows the input path instead of the directory.
        Ok((parent, name))
    }

    fn row(&self, path: &Path, name: String) -> Option<Row> {
        let (parent, leaf) = self.open_parent(path).ok()?;
        let metadata = parent.symlink_metadata(leaf).ok()?;
        if metadata.is_dir() {
            return Some(Row {
                path: name,
                kind: EntryKind::Directory,
                text: None,
            });
        }
        if !metadata.is_file() {
            return None;
        }
        let mut text = None;
        if metadata.len() <= FILE_BYTES as u64 {
            let mut options = OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            if let Ok(file) = parent.open_with(leaf, &options) {
                let mut bytes = Vec::new();
                if file
                    .take(FILE_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .is_ok()
                    && bytes.len() <= FILE_BYTES
                    && !bytes.contains(&0)
                {
                    text = String::from_utf8(bytes).ok();
                }
            }
        }
        Some(Row {
            path: name,
            kind: EntryKind::File,
            text,
        })
    }

    fn ignored(&self, path: &Path, directory: bool) -> bool {
        let mut matcher = GitignoreBuilder::new(&self.root);
        let mut parent = self.root.clone();
        for leaf in [".gitignore", ".ignore"] {
            let file = parent.join(leaf);
            if file.symlink_metadata().is_ok_and(|m| m.is_file()) {
                matcher.add(file);
            }
        }
        if let Some(ancestors) = path.parent() {
            for component in ancestors.components() {
                parent.push(component);
                for leaf in [".gitignore", ".ignore"] {
                    let file = parent.join(leaf);
                    if file.symlink_metadata().is_ok_and(|m| m.is_file()) {
                        matcher.add(file);
                    }
                }
            }
        }
        matcher
            .build()
            .is_ok_and(|m| m.matched_path_or_any_parents(path, directory).is_ignore())
    }

    pub fn walk(&self, start: &Path) -> Result<Vec<Row>> {
        self.verify()?;
        if !self.allows(start) {
            return Ok(Vec::new());
        }
        let full = self.root.join(start);
        if !start.as_os_str().is_empty() {
            let (dir, leaf) = self.open_parent(start)?;
            let metadata = match dir.symlink_metadata(leaf) {
                Ok(value) => value,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(error) => return Err(error.into()),
            };
            if self.ignored(start, metadata.is_dir()) {
                return Ok(Vec::new());
            }
            if !metadata.is_dir() {
                return Ok(label(start)
                    .and_then(|name| self.row(start, name))
                    .into_iter()
                    .collect());
            }
        }
        let root = self.root.clone();
        let excluded = self.excluded.clone();
        let mut builder = WalkBuilder::new(full);
        builder.hidden(false).git_global(false).git_exclude(false).require_git(false).parents(false)
            .follow_links(false).filter_entry(move|entry| {
                let path=entry.path();
                !excluded.iter().any(|base|path.starts_with(base)) &&
                    path.strip_prefix(&root).is_ok_and(|relative|relative.components().all(|p|matches!(p,
                        Component::Normal(name) if ![".git",".pilsner",".paseo"].iter().any(|reserved|name.eq_ignore_ascii_case(reserved)))))
            });
        let mut rows = Vec::new();
        let mut remaining = TEXT_BUDGET;
        for entry in builder.build().filter_map(Result::ok) {
            let Ok(relative) = entry.path().strip_prefix(&self.root) else {
                continue;
            };
            if relative.as_os_str().is_empty()
                || (start != Path::new("")
                    && self.ignored(relative, entry.file_type().is_some_and(|t| t.is_dir())))
            {
                continue;
            }
            if let Some(mut row) = label(relative).and_then(|name| self.row(relative, name)) {
                row.limit(&mut remaining);
                ensure!(
                    rows.len() < MAX_ENTRIES,
                    "Workspace exceeds the index entry limit"
                );
                rows.push(row);
            }
        }
        Ok(rows)
    }
}

pub(crate) fn label(path: &Path) -> Option<String> {
    let mut components = Vec::new();
    for part in path.components() {
        if let Component::Normal(name) = part {
            components.push(name.to_str()?);
        } else {
            return None;
        }
    }
    Some(components.join("/"))
}

impl Row {
    pub(crate) fn limit(&mut self, remaining: &mut usize) {
        if let Some(text) = self.text.as_ref() {
            if text.len() <= *remaining {
                *remaining -= text.len();
            } else {
                self.text = None;
            }
        }
    }
}
