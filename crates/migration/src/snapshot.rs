use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

pub fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("inspect {}", path.display())),
    }
}

fn directory(path: &Path) -> Result<Option<fs::ReadDir>> {
    let Some(info) = metadata(path)? else {
        return Ok(None);
    };
    ensure!(
        info.is_dir(),
        "expected a real directory: {}",
        path.display()
    );
    Ok(Some(fs::read_dir(path)?))
}

pub(crate) fn same(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (a.dev(), a.ino(), a.ctime(), a.ctime_nsec())
            != (b.dev(), b.ino(), b.ctime(), b.ctime_nsec())
        {
            return false;
        }
    }
    b.is_file() && a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

fn manifest(root: &Path) -> Result<BTreeMap<PathBuf, Metadata>> {
    let mut paths = BTreeMap::new();
    let mut add = |relative: PathBuf| -> Result<()> {
        let path = root.join(&relative);
        if let Some(info) = metadata(&path)? {
            ensure!(
                info.is_file(),
                "expected a regular file: {}",
                path.display()
            );
            paths.insert(relative, info);
        }
        Ok(())
    };
    for name in [
        "server-id",
        "config.json",
        "paseo.db",
        "paseo.db-wal",
        "paseo.db-journal",
    ] {
        add(name.into())?;
    }
    if let Some(entries) = directory(&root.join("schedules"))? {
        for entry in entries {
            let entry = entry?;
            let relative = Path::new("schedules").join(entry.file_name());
            if relative.extension().is_some_and(|v| v == "json") {
                add(relative)?;
            }
        }
    }
    if directory(&root.join("projects"))?.is_some() {
        for name in [
            "projects/projects.json",
            "projects/workspaces.json",
            "projects/workspace-labels.json",
            "projects/workspace-labels.transaction.json",
        ] {
            add(name.into())?;
        }
    }
    if let Some(entries) = directory(&root.join("agents"))? {
        for entry in entries {
            let entry = entry?;
            let relative = Path::new("agents").join(entry.file_name());
            let kind = entry.file_type()?;
            ensure!(!kind.is_symlink(), "agent records must not be symlinked");
            if kind.is_dir() {
                for file in directory(&entry.path())?.context("agent directory changed")? {
                    let file = file?;
                    let relative = relative.join(file.file_name());
                    if relative.extension().is_some_and(|v| v == "json") {
                        add(relative)?;
                    }
                }
            } else if relative.extension().is_some_and(|v| v == "json") {
                add(relative)?;
            }
        }
    }
    ensure!(
        paths.contains_key(Path::new("paseo.db"))
            || paths.keys().any(|path| {
                path.starts_with("agents")
                    || path.starts_with("projects")
                    || path == Path::new("server-id")
            }),
        "source has no recognized Paseo records"
    );
    ensure!(
        !paths.contains_key(Path::new("paseo.db-journal")),
        "Paseo has a rollback journal; stop it cleanly before importing"
    );
    ensure!(
        !paths.contains_key(Path::new("paseo.db-wal")) || paths.contains_key(Path::new("paseo.db")),
        "Paseo has a WAL without its database"
    );
    Ok(paths)
}

pub(crate) fn private_tempdir(prefix: &str, parent: &Path) -> Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    Ok(builder.tempdir_in(parent)?)
}

pub struct Snapshot {
    directory: TempDir,
    pub files: Vec<PathBuf>,
    pub digest: String,
}

impl Snapshot {
    pub fn path(&self) -> &Path {
        self.directory.path()
    }
}

/// Copy only recognized files into a private directory. SQLite builds its WAL
/// index there, so opening the snapshot never creates a source -shm file.
pub fn capture(root: &Path) -> Result<Snapshot> {
    let before = manifest(root)?;
    let temporary = std::env::temp_dir().canonicalize()?;
    ensure!(
        !temporary.starts_with(root),
        "temporary directory must be outside the Paseo home"
    );
    let directory = private_tempdir("pilsner-paseo-", &temporary)?;
    let mut hash = Sha256::new();
    hash.update(b"pilsner-paseo-snapshot-v2\0");
    let mut buffer = vec![0; 64 * 1024];
    for (relative, expected) in &before {
        let source = root.join(relative);
        let mut file = File::open(&source)?;
        ensure!(
            same(expected, &file.metadata()?),
            "Paseo source changed during snapshot"
        );
        let destination = directory.path().join(relative);
        fs::create_dir_all(
            destination
                .parent()
                .context("snapshot path has no parent")?,
        )?;
        let mut out = File::create(destination)?;
        let name = relative.as_os_str().as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(expected.len().to_le_bytes());
        let mut copied = 0u64;
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            copied += count as u64;
            ensure!(
                copied <= expected.len(),
                "Paseo source changed during snapshot"
            );
            hash.update(&buffer[..count]);
            out.write_all(&buffer[..count])?;
        }
        ensure!(
            copied == expected.len() && same(expected, &file.metadata()?),
            "Paseo source changed during snapshot"
        );
    }
    let after = manifest(root)?;
    ensure!(
        before.len() == after.len()
            && before.iter().all(|(path, expected)| after
                .get(path)
                .is_some_and(|actual| same(expected, actual))),
        "Paseo source changed during snapshot; stop its daemon and retry"
    );
    Ok(Snapshot {
        directory,
        files: before.into_keys().collect(),
        digest: base16ct::lower::encode_string(&hash.finalize()),
    })
}
