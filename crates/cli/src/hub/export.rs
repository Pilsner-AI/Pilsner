use anyhow::{Context, Result, bail, ensure};
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, Metadata, OpenOptions},
};
use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

const MAX_FILES: usize = 512;
const MAX_FILE: usize = 256 * 1024;
const MAX_BATCH: usize = 8 * 1024 * 1024;

pub(super) fn write(
    directory: &Path,
    triggers: &[(String, String)],
    force: bool,
) -> Result<(usize, usize)> {
    write_checked(directory, triggers, |dest| {
        ensure!(
            force,
            "{dest} already exists with different contents. Pass --force to replace it."
        );
        Ok(())
    })
}

pub(super) fn write_checked(
    directory: &Path,
    triggers: &[(String, String)],
    mut confirm_replace: impl FnMut(&str) -> Result<()>,
) -> Result<(usize, usize)> {
    ensure!(triggers.len() <= MAX_FILES, "Too many triggers to export");
    let mut names = BTreeSet::new();
    let mut bytes = 0;
    for (name, yaml) in triggers {
        ensure!(safe_name(name), "Hub returned an unsafe trigger name");
        ensure!(names.insert(name), "Hub returned a duplicate trigger name");
        ensure!(
            yaml.len() <= MAX_FILE,
            "Trigger YAML exceeds the export limit"
        );
        bytes += yaml.len();
        ensure!(
            bytes <= MAX_BATCH,
            "Trigger YAML exceeds the export batch limit"
        );
    }

    let dir = open_directory(directory)?;
    let mut changes = Vec::new();
    let mut unchanged = 0;
    let mut inspected_bytes = 0;
    for (name, yaml) in triggers {
        let dest = format!("{name}.yml");
        let before = inspect(&dir, &dest)?;
        inspected_bytes += before.as_ref().map_or(0, |file| file.bytes.len());
        ensure!(
            inspected_bytes <= MAX_BATCH,
            "Existing trigger files exceed the comparison batch limit"
        );
        if before
            .as_ref()
            .is_some_and(|file| file.bytes == yaml.as_bytes())
        {
            unchanged += 1;
            continue;
        }
        if before.is_some() {
            confirm_replace(&dest)?;
        }
        changes.push((dest, yaml, before));
    }

    let staged: Vec<_> = changes
        .iter()
        .map(|(_, yaml, _)| stage(&dir, yaml.as_bytes()))
        .collect::<Result<_>>()?;
    for (dest, _, before) in &changes {
        check_current(&dir, dest, before.as_ref())?;
    }
    for ((dest, _, before), temp) in changes.iter().zip(&staged) {
        if let Some(before) = before {
            // Portable rename is atomic, but it cannot compare the destination inode.
            check_current(&dir, dest, Some(before))?;
            dir.rename(&temp.name, &dir, dest)
                .with_context(|| format!("Cannot replace {dest}"))?;
        } else {
            dir.hard_link(&temp.name, &dir, dest).with_context(|| {
                format!("Cannot publish {dest} without replacing an existing file")
            })?;
        }
    }
    Ok((changes.len(), unchanged))
}

fn safe_name(name: &str) -> bool {
    name.len() <= 64
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
        && !matches!(name, "con" | "prn" | "aux" | "nul")
        && !["com", "lpt"].into_iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
        })
}

fn open_directory(path: &Path) -> Result<Dir> {
    let path = std::path::absolute(path).context("Cannot resolve the export directory")?;
    let mut anchor = PathBuf::new();
    let mut dir = None;
    for (i, component) in path.components().enumerate() {
        ensure!(i < 256, "Export directory path is too deep");
        match component {
            Component::Prefix(_) | Component::RootDir if dir.is_none() => anchor.push(component),
            Component::Normal(name) => {
                let parent = match dir.take() {
                    Some(dir) => dir,
                    None => Dir::open_ambient_dir(&anchor, ambient_authority())
                        .context("Cannot open the export root")?,
                };
                dir = Some(match parent.open_dir_nofollow(name) {
                    Ok(child) => child,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        match parent.create_dir(name) {
                            Ok(()) => (),
                            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
                            Err(err) => {
                                return Err(err).context("Cannot create the export directory");
                            }
                        }
                        parent
                            .open_dir_nofollow(name)
                            .context("Cannot open the new export directory")?
                    }
                    Err(err) => {
                        return Err(err)
                            .context("Cannot open the export directory without following links");
                    }
                });
            }
            Component::CurDir => (),
            _ => bail!("Use an export directory without parent path components"),
        }
    }
    match dir {
        Some(dir) => Ok(dir),
        None => Dir::open_ambient_dir(anchor, ambient_authority())
            .context("Cannot open the export root"),
    }
}

#[derive(PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Stamp {
    fn read(meta: &Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use cap_std::fs::MetadataExt as _;
        Ok(Self {
            device: MetadataExt::dev(meta),
            inode: MetadataExt::ino(meta),
            len: meta.len(),
            modified: meta.modified()?.into_std(),
            #[cfg(unix)]
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

#[derive(PartialEq, Eq)]
struct Existing {
    stamp: Stamp,
    bytes: Vec<u8>,
}

fn inspect(dir: &Dir, dest: &str) -> Result<Option<Existing>> {
    let meta = match dir.symlink_metadata(dest) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("Cannot inspect {dest}")),
    };
    ensure!(
        meta.is_file(),
        "{dest} must be a regular file and must not use a symlink"
    );
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = dir
        .open_with(dest, &opts)
        .with_context(|| format!("Cannot open {dest}"))?;
    let opened = file.metadata()?;
    ensure!(opened.is_file(), "{dest} must be a regular file");
    ensure!(
        opened.len() <= MAX_FILE as u64,
        "{dest} exceeds the export comparison limit"
    );
    let stamp = Stamp::read(&meta)?;
    ensure!(
        Stamp::read(&opened)? == stamp,
        "{dest} changed during export"
    );
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_FILE && Stamp::read(&file.metadata()?)? == stamp,
        "{dest} changed during export"
    );
    Ok(Some(Existing { stamp, bytes }))
}

fn check_current(dir: &Dir, dest: &str, before: Option<&Existing>) -> Result<()> {
    ensure!(
        inspect(dir, dest)?.as_ref() == before,
        "{dest} changed during export"
    );
    Ok(())
}

struct Staged<'a> {
    dir: &'a Dir,
    name: String,
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        let _ = self.dir.remove_file(&self.name);
    }
}

fn stage<'a>(dir: &'a Dir, bytes: &[u8]) -> Result<Staged<'a>> {
    let name = format!(".pilsner-export-{}.tmp", uuid::Uuid::new_v4().simple());
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = dir
        .open_with(&name, &opts)
        .context("Cannot create a staged export file")?;
    let staged = Staged { dir, name };
    file.write_all(bytes)
        .context("Cannot write the staged export file")?;
    file.sync_all()
        .context("Cannot sync the staged export file")?;
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap().join("triggers");
        fs::create_dir(&path).unwrap();
        (temp, path)
    }

    #[test]
    fn conflict_preflights_all_files_then_force_replaces_only_changed_files() -> Result<()> {
        let (_temp, dir) = fixture();
        let old = dir.join("old.yml");
        let same = dir.join("same.yml");
        fs::write(&old, "original")?;
        fs::write(&same, "same")?;
        let dir_handle = open_directory(&dir)?;
        let original_same = inspect(&dir_handle, "same.yml")?.unwrap();
        let triggers = [
            ("new".into(), "new state".into()),
            ("old".into(), "edited".into()),
            ("same".into(), "same".into()),
        ];
        assert!(
            write(&dir, &triggers, false)
                .unwrap_err()
                .to_string()
                .contains("--force")
        );
        assert!(!dir.join("new.yml").exists());
        assert_eq!(fs::read_to_string(&old)?, "original");
        assert_eq!(write(&dir, &triggers, true)?, (2, 1));
        assert_eq!(fs::read_to_string(&old)?, "edited");
        assert_eq!(fs::read_to_string(dir.join("new.yml"))?, "new state");
        assert!(inspect(&dir_handle, "same.yml")?.unwrap() == original_same);
        assert_eq!(write(&dir, &triggers, false)?, (0, 3));
        assert_eq!(fs::read_dir(&dir)?.count(), 3);
        Ok(())
    }

    #[test]
    fn rejects_unsafe_or_duplicate_names_before_creating_the_destination() {
        let (temp, _) = fixture();
        let dir = temp.path().join("reject");
        for name in [
            "../other", "a/b", "a\\b", "aux", "com1", "NUl", ".git", "one.yml",
        ] {
            assert!(write(&dir, &[(name.into(), "fixture".into())], true).is_err());
        }
        assert!(
            write(
                &dir,
                &[("same".into(), "a".into()), ("same".into(), "b".into())],
                true
            )
            .is_err()
        );
        assert!(!dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn protects_symlink_targets_and_creates_private_files() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let (temp, dir) = fixture();
        let outside = temp.path().join("outside");
        fs::write(&outside, "untouched")?;
        symlink(&outside, dir.join("linked.yml"))?;
        let input = [
            ("new".into(), "new".into()),
            ("linked".into(), "changed".into()),
        ];
        assert!(write(&dir, &input, true).is_err());
        assert_eq!(fs::read_to_string(&outside)?, "untouched");
        assert!(!dir.join("new.yml").exists());

        let alias = temp.path().join("alias");
        symlink(&dir, &alias)?;
        assert!(write(&alias.join("nested"), &input, true).is_err());
        assert!(!dir.join("nested").exists());
        let child = dir.join("created/deeply");
        assert_eq!(write(&child, &input[..1], false)?, (1, 0));
        assert_eq!(
            fs::metadata(child.join("new.yml"))?.permissions().mode() & 0o077,
            0
        );
        Ok(())
    }
}
