//! Bounded project icon search. The caller owns image validation and root authorization.
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{
    ffi::OsString,
    io::Read,
    path::{Component, Path, PathBuf},
};

// Compatibility order from Paseo's frozen project-icon discovery contract.
const PATTERNS: &[&str] = &[
    "favicon.svg",
    "favicon.png",
    "favicon-*.svg",
    "favicon-*.png",
    "favico.svg",
    "favico.png",
    "icon.svg",
    "icon.png",
    "app-icon.svg",
    "app-icon.png",
    "apple-touch-icon.png",
    "apple-touch-icon-*.png",
    "icon-*.png",
    "android-chrome-*.png",
    "safari-pinned-tab.svg",
    "mstile-*.png",
    "logo.svg",
    "logo.png",
    "favicon.ico",
    "favico.ico",
];
const PRIORITY: &[&[&str]] = &[
    &["public"],
    &["static"],
    &["priv", "static"],
    &["assets"],
    &["images"],
    &["img"],
];
const MONOREPOS: &[&str] = &["packages", "apps"];
const IGNORED: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".output",
    "coverage",
    ".cache",
    "vendor",
    "src",
    "lib",
    "test",
    "tests",
    "__tests__",
];

const PRIORITY_DEPTH: u8 = 2;
const MAX_ICON_BYTES: usize = 32 * 1024;
const MAX_TOTAL_BYTES: usize = 512 * 1024;
const MAX_ENTRIES: usize = 4096;
const MAX_ENTRIES_PER_DIR: usize = 512;
const MAX_DIR_OPENS: usize = 256;
const MAX_FILE_PROBES: usize = 32;
const MAX_ROOT_COMPONENTS: usize = 64;

/// Return the first accepted icon, preserving the frozen search priorities.
/// Discovery never follows symbolic links or reads special or hard-linked files.
pub fn discover(root: &Path, accept: impl FnMut(&[u8]) -> bool) -> Option<Vec<u8>> {
    let root = open_root(root)?;
    let mut search = Search {
        accept,
        entries: MAX_ENTRIES,
        dirs: MAX_DIR_OPENS,
        probes: MAX_FILE_PROBES,
        bytes: MAX_TOTAL_BYTES,
    };
    search
        .priority(&root)
        .or_else(|| search.monorepos(&root))
        .or_else(|| search.in_dir(&root, 0))
}

struct Search<F> {
    accept: F,
    entries: usize,
    dirs: usize,
    probes: usize,
    bytes: usize,
}

impl<F: FnMut(&[u8]) -> bool> Search<F> {
    fn priority(&mut self, base: &Dir) -> Option<Vec<u8>> {
        PRIORITY.iter().find_map(|parts| {
            let (first, rest) = parts.split_first()?;
            let dir = self.open(base, first.as_ref())?;
            let dir = rest
                .iter()
                .try_fold(dir, |dir, part| self.open(&dir, part.as_ref()))?;
            self.in_dir(&dir, PRIORITY_DEPTH)
        })
    }

    fn monorepos(&mut self, root: &Dir) -> Option<Vec<u8>> {
        MONOREPOS.iter().find_map(|name| {
            let dir = self.open(root, name.as_ref())?;
            self.names(&dir)?.into_iter().find_map(|name| {
                // A package named "src" is eligible, but recursive scans still
                // skip ignored directory names inside its priority directories.
                let package = self.open(&dir, name.as_ref())?;
                self.priority(&package).or_else(|| self.in_dir(&package, 0))
            })
        })
    }

    fn open(&mut self, base: &Dir, name: &Path) -> Option<Dir> {
        self.dirs = self.dirs.checked_sub(1)?;
        base.open_dir_nofollow(name).ok()
    }

    fn names(&mut self, dir: &Dir) -> Option<Vec<OsString>> {
        let limit = self.entries.min(MAX_ENTRIES_PER_DIR);
        if limit == 0 || self.probes == 0 || self.bytes == 0 {
            return None;
        }
        let mut names = Vec::new();
        for entry in dir.entries().ok()?.take(limit) {
            self.entries -= 1;
            if let Ok(entry) = entry {
                names.push(entry.file_name());
            }
        }
        names.sort_unstable();
        Some(names)
    }

    fn in_dir(&mut self, dir: &Dir, depth: u8) -> Option<Vec<u8>> {
        let names = self.names(dir)?;
        for pattern in PATTERNS {
            for name in &names {
                if self.probes == 0 || self.bytes == 0 {
                    return None;
                }
                if name
                    .to_str()
                    .is_some_and(|name| matches_pattern(name, pattern))
                    && let Some(icon) = self.candidate(dir, name.as_ref())
                {
                    return Some(icon);
                }
            }
        }
        if depth > 0 {
            for name in names {
                if self.dirs == 0 || self.entries == 0 || self.probes == 0 || self.bytes == 0 {
                    break;
                }
                if name.to_str().is_some_and(|name| !IGNORED.contains(&name))
                    && let Some(child) = self.open(dir, name.as_ref())
                    && let Some(icon) = self.in_dir(&child, depth - 1)
                {
                    return Some(icon);
                }
            }
        }
        None
    }

    fn candidate(&mut self, dir: &Dir, name: &Path) -> Option<Vec<u8>> {
        self.probes = self.probes.checked_sub(1)?;
        // Reserve one extra byte to reject files that grow during the bounded read.
        let limit = MAX_ICON_BYTES.min(self.bytes.checked_sub(1)?);
        let valid = |meta: &cap_std::fs::Metadata| {
            meta.is_file()
                && MetadataExt::nlink(meta) == 1
                && (1..=limit as u64).contains(&meta.len())
        };
        if !valid(&dir.symlink_metadata(name).ok()?) {
            return None;
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = dir.open_with(name, &options).ok()?;
        let before = file.metadata().ok()?;
        if !valid(&before) {
            return None;
        }
        let mut bytes = Vec::new();
        let result = (&file).take((limit + 1) as u64).read_to_end(&mut bytes);
        self.bytes -= bytes.len();
        result.ok()?;
        let after = file.metadata().ok()?;
        if !valid(&after)
            || before.len() != bytes.len() as u64
            || before.len() != after.len()
            || before.modified().ok()? != after.modified().ok()?
        {
            return None;
        }
        (self.accept)(&bytes).then_some(bytes)
    }
}

fn matches_pattern(name: &str, pattern: &str) -> bool {
    match pattern.split_once('*') {
        Some((head, tail)) => name
            .strip_prefix(head)
            .is_some_and(|suffix| suffix.ends_with(tail)),
        None => name == pattern,
    }
}

fn open_root(path: &Path) -> Option<Dir> {
    if !path.is_absolute() {
        return None;
    }
    let mut anchor = PathBuf::new();
    let mut dir: Option<Dir> = None;
    for (index, part) in path.components().enumerate() {
        if index >= MAX_ROOT_COMPONENTS {
            return None;
        }
        match part {
            Component::Prefix(_) | Component::RootDir if dir.is_none() => anchor.push(part),
            Component::Normal(name) => {
                let base = match dir.take() {
                    Some(dir) => dir,
                    None => Dir::open_ambient_dir(&anchor, ambient_authority()).ok()?,
                };
                dir = Some(base.open_dir_nofollow(name).ok()?);
            }
            Component::CurDir => (),
            _ => return None,
        }
    }
    dir.or_else(|| Dir::open_ambient_dir(anchor, ambient_authority()).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn place(root: &Path, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
        let target = root.join(name);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(target, bytes)?;
        Ok(())
    }

    #[test]
    fn matches_frozen_layout_and_pattern_priorities_without_reading_later_matches()
    -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        place(&root, "favicon.svg", b"root")?;
        place(&root, "apps/web/public/favicon.svg", b"app")?;
        place(&root, "packages/tool/logo.png", b"package")?;
        place(
            &root,
            "packages/tool/priv/static/favicon.ico",
            b"package-priority",
        )?;
        place(&root, "static/icon.png", b"static")?;
        place(&root, "public/favicon.ico", b"ico")?;
        place(&root, "public/favicon-32.png", b"png")?;
        place(&root, "public/favicon.svg", b"rejected")?;
        let mut examined = Vec::new();
        assert_eq!(
            discover(&root, |bytes| {
                examined.push(bytes.to_vec());
                bytes != b"rejected"
            }),
            Some(b"png".to_vec())
        );
        assert_eq!(examined, [b"rejected".as_slice(), b"png".as_slice()]);
        fs::remove_dir_all(root.join("public"))?;
        fs::remove_dir_all(root.join("static"))?;
        assert_eq!(
            discover(&root, |_| true),
            Some(b"package-priority".to_vec())
        );
        fs::remove_dir_all(root.join("packages/tool/priv"))?;
        assert_eq!(discover(&root, |_| true), Some(b"package".to_vec()));
        fs::remove_dir_all(root.join("packages"))?;
        assert_eq!(discover(&root, |_| true), Some(b"app".to_vec()));
        fs::remove_dir_all(root.join("apps"))?;
        assert_eq!(discover(&root, |_| true), Some(b"root".to_vec()));
        Ok(())
    }

    #[test]
    fn skips_ignored_overdeep_and_oversized_candidates() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        place(&root, "nested/favicon.svg", b"unsearched")?;
        place(&root, "public/src/favicon.svg", b"ignored")?;
        place(&root, "public/a/b/c/favicon.svg", b"too deep")?;
        place(
            &root,
            "public/a/b/favicon.svg",
            &vec![b'x'; MAX_ICON_BYTES + 1],
        )?;
        place(&root, "public/a/b/icon.png", b"depth-boundary")?;
        assert_eq!(discover(&root, |_| true), Some(b"depth-boundary".to_vec()));
        fs::remove_file(root.join("public/a/b/icon.png"))?;
        assert_eq!(discover(&root, |_| true), None);
        Ok(())
    }

    #[test]
    fn caps_candidate_and_byte_work_even_when_all_icons_are_rejected() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        for i in 0..MAX_FILE_PROBES + 1 {
            place(
                &root,
                &format!("public/favicon-{i:03}.png"),
                &vec![b'x'; MAX_ICON_BYTES],
            )?;
        }
        let mut checked = 0;
        assert_eq!(
            discover(&root, |bytes| {
                checked += bytes.len();
                false
            }),
            None
        );
        assert!(checked > 0 && checked <= MAX_TOTAL_BYTES);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn skips_links_and_special_files_without_opening_outside_data() -> anyhow::Result<()> {
        use std::{
            ffi::CString,
            os::unix::{ffi::OsStrExt, fs::symlink},
        };
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let root = base.join("project");
        fs::create_dir(&root)?;
        place(&base, "outside/favicon.svg", b"outside")?;
        let outside = base.join("outside/favicon.svg");
        symlink(base.join("outside"), root.join("static"))?;
        symlink(&outside, root.join("favicon.svg"))?;
        fs::hard_link(&outside, root.join("favicon.png"))?;
        let fifo = CString::new(root.join("icon.svg").as_os_str().as_bytes())?;
        // SAFETY: fifo is an owned NUL-terminated path in the disposable fixture.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        place(&root, "logo.svg", b"local")?;
        assert_eq!(discover(&root, |_| true), Some(b"local".to_vec()));
        let alias = base.join("alias");
        symlink(&root, &alias)?;
        assert_eq!(discover(&alias, |_| true), None);
        Ok(())
    }
}
