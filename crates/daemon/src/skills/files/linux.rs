use super::*;
use anyhow::{Context, bail, ensure};
use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, Dir, Mode, OFlags, RenameFlags},
    io::Errno,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Component,
};

const ROOTS: &[&[&str]] = &[
    &[".agents", "skills"],
    &[".claude", "skills"],
    &[".gemini", "config", "skills"],
];
const DOC: &str = "SKILL.md";
const MARKER: &str = ".pilsner-owner";
const VERSION: &str = "pilsner-skill-v1";
const LIMIT: u64 = 256 * 1024;
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const PRIVATE: Mode = Mode::RUSR.union(Mode::WUSR);

fn token(text: &str, limit: usize) -> bool {
    !text.is_empty()
        && text.len() <= limit
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn validate<'a>(owner: &str, bundle: &[(&'a str, &'a str)]) -> Result<BTreeMap<&'a str, &'a str>> {
    ensure!(token(owner, 256), "invalid skill owner");
    ensure!(bundle.len() <= 64, "too many embedded skills");
    let mut map = BTreeMap::new();
    for &(slug, contents) in bundle {
        ensure!(
            token(slug, 64)
                && contents.len() as u64 <= LIMIT
                && map.insert(slug, contents).is_none(),
            "invalid embedded skill"
        );
    }
    Ok(map)
}

fn open_home(path: &Path) -> Result<OwnedFd> {
    ensure!(
        path.is_absolute()
            && path.parent().is_some()
            && !path
                .components()
                .any(|part| matches!(part, Component::ParentDir)),
        "invalid skill home"
    );
    let mut dir = fs::open("/", DIR_FLAGS, Mode::empty())?;
    for part in path.components() {
        if let Component::Normal(name) = part {
            dir = fs::openat(&dir, name, DIR_FLAGS, Mode::empty())
                .context("could not open skill home")?;
        }
    }
    Ok(dir)
}

fn same(left: &OwnedFd, right: &OwnedFd) -> Result<bool> {
    let a = fs::fstat(left)?;
    let b = fs::fstat(right)?;
    Ok(a.st_dev == b.st_dev && a.st_ino == b.st_ino)
}

enum Root {
    Missing,
    Blocked,
    Found(OwnedFd),
}

fn root(home: &OwnedFd, parts: &[&str], create: bool) -> Result<Root> {
    let uid = fs::fstat(home)?.st_uid;
    let mut dir = fs::openat(home, ".", DIR_FLAGS, Mode::empty())?;
    for name in parts {
        let child = match fs::openat(&dir, *name, DIR_FLAGS, Mode::empty()) {
            Ok(child) => child,
            Err(Errno::NOENT) if !create => return Ok(Root::Missing),
            Err(Errno::NOENT) => {
                match fs::mkdirat(&dir, *name, Mode::RWXU) {
                    Ok(()) => fs::fsync(&dir)?,
                    Err(Errno::EXIST) => (),
                    Err(error) => return Err(error.into()),
                }
                fs::openat(&dir, *name, DIR_FLAGS, Mode::empty())
                    .context("skill directories changed")?
            }
            Err(Errno::NOTDIR | Errno::LOOP) => return Ok(Root::Blocked),
            Err(error) => return Err(error.into()),
        };
        let stat = fs::fstat(&child)?;
        if stat.st_uid != uid || stat.st_mode & 0o022 != 0 {
            return Ok(Root::Blocked);
        }
        dir = child;
    }
    Ok(Root::Found(dir))
}

fn confirm(path: &Path, home: &OwnedFd, parts: &[&str], anchor: &OwnedFd) -> Result<()> {
    ensure!(same(&open_home(path)?, home)?, "skill home changed");
    let Root::Found(current) = root(home, parts, false)? else {
        bail!("skill directories changed");
    };
    ensure!(same(&current, anchor)?, "skill directories changed");
    Ok(())
}

fn digest(bytes: &[u8]) -> String {
    base16ct::lower::encode_string(&Sha256::digest(bytes))
}

struct Owned {
    dir: OwnedFd,
    digest: String,
}

enum Entry {
    Missing,
    Blocked,
    Owned(Owned),
}

fn read(dir: &OwnedFd, name: &str, limit: u64, private: bool) -> Result<Vec<u8>> {
    let before = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    ensure!(
        fs::FileType::from_raw_mode(before.st_mode) == fs::FileType::RegularFile,
        "skill contains a nonregular file"
    );
    let file = File::from(fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let stat = file.metadata()?;
    ensure!(
        stat.is_file()
            && stat.dev() == before.st_dev
            && stat.ino() == before.st_ino
            && stat.uid() == fs::fstat(dir)?.st_uid
            && stat.nlink() == 1
            && stat.len() <= limit
            && stat.mode() & 0o022 == 0
            && (!private || stat.mode() & 0o077 == 0),
        "skill file is unsafe"
    );
    let mut bytes = Vec::new();
    (&file).take(limit + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    ensure!(
        bytes.len() as u64 == stat.len()
            && after.len() == stat.len()
            && after.mtime() == stat.mtime()
            && after.mtime_nsec() == stat.mtime_nsec()
            && after.ctime() == stat.ctime()
            && after.ctime_nsec() == stat.ctime_nsec()
            && after.nlink() == 1,
        "skill file changed"
    );
    Ok(bytes)
}

fn exact_owned(dir: OwnedFd, owner: &str, uid: u32) -> Result<Owned> {
    let stat = fs::fstat(&dir)?;
    ensure!(
        stat.st_uid == uid && stat.st_mode & 0o022 == 0,
        "skill directory is unsafe"
    );
    let mut found = [false; 2];
    for entry in Dir::read_from(&dir)? {
        match entry?.file_name().to_bytes() {
            b"." | b".." => (),
            b"SKILL.md" if !found[0] => found[0] = true,
            b".pilsner-owner" if !found[1] => found[1] = true,
            _ => bail!("skill directory contains unmanaged files"),
        }
    }
    ensure!(
        found == [true; 2],
        "skill ownership marker or contents missing"
    );
    let doc = read(&dir, DOC, LIMIT, false)?;
    let digest = digest(&doc);
    let record = format!("{VERSION}\n{owner}\n{digest}\n");
    ensure!(
        read(&dir, MARKER, 512, true)? == record.as_bytes(),
        "skill was edited or is unowned"
    );
    Ok(Owned { dir, digest })
}

fn entry(root: &OwnedFd, slug: &str, owner: &str) -> Result<Entry> {
    Ok(match fs::openat(root, slug, DIR_FLAGS, Mode::empty()) {
        Ok(dir) => match exact_owned(dir, owner, fs::fstat(root)?.st_uid) {
            Ok(owned) => Entry::Owned(owned),
            Err(_) => Entry::Blocked,
        },
        Err(Errno::NOENT) => Entry::Missing,
        Err(Errno::NOTDIR | Errno::LOOP | Errno::ACCESS) => Entry::Blocked,
        Err(error) => return Err(error.into()),
    })
}

pub(super) fn inspect(path: &Path, owner: &str, bundle: &[(&str, &str)]) -> Result<Inventory> {
    let bundle = validate(owner, bundle)?;
    let home = open_home(path)?;
    let mut result = Inventory::default();
    for parts in ROOTS {
        let root = root(&home, parts, false)?;
        if let Root::Found(dir) = &root {
            let retired = super::super::catalog::RETIRED;
            // Only record presence; never open a retired directory or its contents.
            match fs::statat(dir, retired, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => {
                    result.preserved.insert(retired.into());
                }
                Err(Errno::NOENT) => (),
                Err(error) => return Err(error.into()),
            }
        }
        for (&slug, &contents) in &bundle {
            match match &root {
                Root::Missing => Entry::Missing,
                Root::Blocked => Entry::Blocked,
                Root::Found(dir) => entry(dir, slug, owner)?,
            } {
                Entry::Missing => {
                    result.missing.insert(slug.into());
                }
                Entry::Blocked => {
                    result.changed.insert(slug.into());
                    result.blocked.insert(slug.into());
                    if matches!(root, Root::Found(_)) {
                        result.preserved.insert(slug.into());
                    }
                }
                Entry::Owned(state) => {
                    result.installed.insert(slug.into());
                    if digest(contents.as_bytes()) != state.digest {
                        result.changed.insert(slug.into());
                    }
                }
            }
        }
    }
    Ok(result)
}

struct Stage<'a> {
    root: &'a OwnedFd,
    name: String,
    dir: OwnedFd,
}

impl<'a> Stage<'a> {
    fn create(root: &'a OwnedFd) -> Result<Self> {
        let name = format!(".pilsner-stage-{}", pilsner_domain::id("skill"));
        fs::mkdirat(root, &name, Mode::RWXU)?;
        let dir = fs::openat(root, &name, DIR_FLAGS, Mode::empty())?;
        Ok(Self { root, name, dir })
    }

    fn finish(self) -> Result<()> {
        let check = fs::openat(self.root, &self.name, DIR_FLAGS, Mode::empty())?;
        ensure!(same(&self.dir, &check)?, "skill staging changed");
        fs::unlinkat(self.root, &self.name, AtFlags::REMOVEDIR)?;
        fs::fsync(self.root)?;
        Ok(())
    }
}

fn write(dir: &OwnedFd, leaf: &str, bytes: &[u8]) -> Result<()> {
    let fd = fs::openat(
        dir,
        leaf,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        PRIVATE,
    )?;
    fs::fchmod(&fd, PRIVATE)?;
    let mut file = File::from(fd);
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn matches(parent: &OwnedFd, name: &str, owner: &str, expected: &Owned) -> Result<bool> {
    match entry(parent, name, owner)? {
        Entry::Owned(current) => {
            Ok(current.digest == expected.digest && same(&current.dir, &expected.dir)?)
        }
        _ => Ok(false),
    }
}

fn cleanup(stage: &Stage<'_>, name: &str, owner: &str, expected: &Owned) -> Result<()> {
    ensure!(
        matches(&stage.dir, name, owner, expected)?,
        "preserved unexpected skill staging data"
    );
    fs::unlinkat(&expected.dir, DOC, AtFlags::empty())?;
    fs::unlinkat(&expected.dir, MARKER, AtFlags::empty())?;
    fs::fsync(&expected.dir)?;
    fs::unlinkat(&stage.dir, name, AtFlags::REMOVEDIR)?;
    fs::fsync(&stage.dir)?;
    Ok(())
}

struct Location<'a> {
    path: &'a Path,
    home: &'a OwnedFd,
    parts: &'a [&'a str],
    dir: &'a OwnedFd,
}

impl Location<'_> {
    fn confirm(&self) -> Result<()> {
        confirm(self.path, self.home, self.parts, self.dir)
    }
}

fn discard(stage: Stage<'_>, owner: &str, expected: &Owned) {
    if cleanup(&stage, "entry", owner, expected).is_ok() {
        let _ = stage.finish();
    }
}

fn publish(
    location: &Location<'_>,
    owner: &str,
    slug: &str,
    contents: &str,
    authorize: &impl Fn() -> Result<()>,
) -> Result<()> {
    let root = location.dir;
    let desired = digest(contents.as_bytes());
    let previous = match entry(root, slug, owner)? {
        Entry::Missing => None,
        Entry::Blocked => bail!("skill was edited or is unowned"),
        Entry::Owned(owned) if owned.digest == desired => return Ok(()),
        Entry::Owned(owned) => Some(owned),
    };
    let stage = Stage::create(root)?;
    fs::mkdirat(&stage.dir, "entry", Mode::RWXU)?;
    let dir = fs::openat(&stage.dir, "entry", DIR_FLAGS, Mode::empty())?;
    write(&dir, DOC, contents.as_bytes())?;
    write(
        &dir,
        MARKER,
        format!("{VERSION}\n{owner}\n{desired}\n").as_bytes(),
    )?;
    fs::fsync(&dir)?;
    fs::fsync(&stage.dir)?;
    let new = Owned {
        dir,
        digest: desired,
    };
    let approved = authorize().and_then(|()| {
        location.confirm()?;
        ensure!(
            matches(&stage.dir, "entry", owner, &new)?,
            "skill staging changed"
        );
        Ok(())
    });
    if let Err(error) = approved {
        discard(stage, owner, &new);
        return Err(error);
    }
    if let Some(old) = previous {
        if !matches(root, slug, owner, &old)? {
            discard(stage, owner, &new);
            bail!("skill changed during publication");
        }
        if let Err(error) =
            fs::renameat_with(&stage.dir, "entry", root, slug, RenameFlags::EXCHANGE)
        {
            discard(stage, owner, &new);
            return Err(error.into());
        }
        let visible = matches(root, slug, owner, &new)?;
        if !matches(&stage.dir, "entry", owner, &old)? || !visible {
            // Preserve both versions on a race. Exchange back only while our staged version
            // is still the visible one; a concurrent replacement must never be overwritten.
            if visible {
                let _ = fs::renameat_with(&stage.dir, "entry", root, slug, RenameFlags::EXCHANGE);
            }
            bail!("skill changed during publication");
        }
        fs::fsync(root)?;
        fs::fsync(&stage.dir)?;
        cleanup(&stage, "entry", owner, &old)?;
    } else {
        if let Err(error) =
            fs::renameat_with(&stage.dir, "entry", root, slug, RenameFlags::NOREPLACE)
        {
            discard(stage, owner, &new);
            return Err(error)
                .context("could not publish skill without replacing an existing entry");
        }
        ensure!(
            matches(root, slug, owner, &new)?,
            "skill changed during publication"
        );
        fs::fsync(root)?;
        fs::fsync(&stage.dir)?;
    }
    stage.finish()
}

fn remove(root: &OwnedFd, owner: &str, slug: &str) -> Result<()> {
    let old = match entry(root, slug, owner)? {
        Entry::Missing => return Ok(()),
        Entry::Blocked => bail!("skill was edited or is unowned"),
        Entry::Owned(old) => old,
    };
    let stage = Stage::create(root)?;
    fs::renameat_with(root, slug, &stage.dir, "entry", RenameFlags::NOREPLACE)?;
    if !matches(&stage.dir, "entry", owner, &old)? {
        let _ = fs::renameat_with(&stage.dir, "entry", root, slug, RenameFlags::NOREPLACE);
        bail!("skill changed during removal");
    }
    fs::fsync(root)?;
    fs::fsync(&stage.dir)?;
    cleanup(&stage, "entry", owner, &old)?;
    stage.finish()
}

pub(super) fn apply(
    path: &Path,
    owner: &str,
    bundle: &[(&str, &str)],
    writes: &BTreeSet<String>,
    removals: &BTreeSet<String>,
    authorize: impl Fn() -> Result<()>,
) -> Result<()> {
    let bundle = validate(owner, bundle)?;
    ensure!(
        writes.is_disjoint(removals)
            && writes
                .iter()
                .chain(removals)
                .all(|slug| bundle.contains_key(slug.as_str())),
        "invalid skill file requests"
    );
    if writes.is_empty() && removals.is_empty() {
        return Ok(());
    }
    let home = open_home(path)?;
    // Check every provider before modifying any of them, including selected removals.
    for parts in ROOTS {
        match root(&home, parts, false)? {
            Root::Missing => (),
            Root::Blocked => bail!("skill provider directory is unsafe"),
            Root::Found(dir) => {
                for slug in writes.iter().chain(removals) {
                    ensure!(
                        !matches!(entry(&dir, slug, owner)?, Entry::Blocked),
                        "skill was edited or is unowned"
                    );
                }
            }
        }
    }
    for parts in ROOTS {
        authorize()?;
        ensure!(same(&open_home(path)?, &home)?, "skill home changed");
        let dir = match root(&home, parts, !writes.is_empty())? {
            Root::Missing => continue,
            Root::Blocked => bail!("skill provider directory is unsafe"),
            Root::Found(dir) => dir,
        };
        let location = Location {
            path,
            home: &home,
            parts,
            dir: &dir,
        };
        for slug in removals {
            authorize()?;
            location.confirm()?;
            remove(&dir, owner, slug)?;
        }
        for slug in writes {
            authorize()?;
            location.confirm()?;
            publish(&location, owner, slug, bundle[slug.as_str()], &authorize)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
