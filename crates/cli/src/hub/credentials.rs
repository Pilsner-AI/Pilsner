use anyhow::Result;
use std::path::Path;

#[cfg(unix)]
pub(super) use private::{logout, lookup, save};

#[cfg(not(unix))]
pub(super) fn lookup(home: &Path, origin: Option<&str>) -> Result<Option<(String, String)>> {
    if let Some(raw) = origin {
        super::http::origin(raw)?;
    }
    match home.join("hub-credentials.json").symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => anyhow::bail!("Private Hub credential storage is unavailable on this platform"),
    }
}

#[cfg(not(unix))]
pub(super) fn save(_home: &Path, _origin: &str, _credential: &str) -> Result<()> {
    anyhow::bail!("Private Hub credential storage is unavailable on this platform")
}

#[cfg(not(unix))]
pub(super) fn logout(home: &Path) -> Result<Option<String>> {
    lookup(home, None).map(|_| None)
}

#[cfg(unix)]
mod private {
    use super::super::http::origin;
    use super::{Path, Result};
    use anyhow::{Context, bail, ensure};
    use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::{
        ambient_authority,
        fs::{
            Dir, DirBuilder, DirBuilderExt, File, Metadata, MetadataExt, OpenOptions,
            OpenOptionsExt,
        },
    };
    use serde::{Deserialize, Serialize};
    use std::{
        collections::BTreeSet,
        io::{self, Read, Write},
        path::{Component, PathBuf},
    };

    const NAME: &str = "hub-credentials.json";
    const LOCK: &str = ".hub-credentials.lock";
    const LIMIT: usize = 128 * 1024;
    const RECORD_LIMIT: usize = 64;
    const INVALID: &str = "Stored Hub login data is invalid";
    const ACCESS: &str = "Cannot access the private Hub credential store under PILSNER_HOME";

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Store {
        version: u8,
        active_origin: Option<String>,
        credentials: Vec<Record>,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Record {
        origin: String,
        credential: String,
    }

    impl Default for Store {
        fn default() -> Self {
            Self {
                version: 1,
                active_origin: None,
                credentials: Vec::new(),
            }
        }
    }

    pub(in crate::hub) fn lookup(
        home: &Path,
        requested: Option<&str>,
    ) -> Result<Option<(String, String)>> {
        let requested = requested.map(origin).transpose()?;
        let Some(dir) = directory(home, false)? else {
            return Ok(None);
        };
        // Replacement is atomic, so a read sees one complete version without creating a lock file.
        let store = read(&dir)?;
        let selected = requested.or(store.active_origin);
        Ok(store
            .credentials
            .into_iter()
            .find(|entry| Some(&entry.origin) == selected.as_ref())
            .map(|entry| (entry.origin, entry.credential)))
    }

    pub(in crate::hub) fn save(home: &Path, raw: &str, credential: &str) -> Result<()> {
        let origin = origin(raw)?;
        ensure!(valid_credential(credential), "Invalid Hub credential");
        let dir = directory(home, true)?.context(ACCESS)?;
        let _guard = lock(&dir)?;
        let mut store = read(&dir)?;
        store.credentials.retain(|entry| entry.origin != origin);
        ensure!(
            store.credentials.len() < RECORD_LIMIT,
            "Too many stored Hub logins"
        );
        store.active_origin = Some(origin.clone());
        store.credentials.push(Record {
            origin,
            credential: credential.into(),
        });
        write(&dir, &store)
    }

    pub(in crate::hub) fn logout(home: &Path) -> Result<Option<String>> {
        let Some(dir) = directory(home, false)? else {
            return Ok(None);
        };
        if matches!(dir.symlink_metadata(NAME), Err(err) if err.kind() == io::ErrorKind::NotFound) {
            return Ok(None);
        }
        let _guard = lock(&dir)?;
        let mut store = read(&dir)?;
        let Some(origin) = store.active_origin.take() else {
            return Ok(None);
        };
        store.credentials.retain(|entry| entry.origin != origin);
        write(&dir, &store)?;
        Ok(Some(origin))
    }

    fn valid_credential(value: &str) -> bool {
        !value.is_empty() && value.len() <= 1024 && value.bytes().all(|b| b.is_ascii_graphic())
    }

    fn directory(home: &Path, create: bool) -> Result<Option<Dir>> {
        let full = std::path::absolute(home).context(ACCESS)?;
        let mut anchor = PathBuf::new();
        let mut dir = None;
        for (i, part) in full.components().enumerate() {
            ensure!(i < 256, "{ACCESS}");
            match part {
                Component::Prefix(_) | Component::RootDir if dir.is_none() => anchor.push(part),
                Component::Normal(name) => {
                    let parent = match dir.take() {
                        Some(dir) => dir,
                        None => {
                            Dir::open_ambient_dir(&anchor, ambient_authority()).context(ACCESS)?
                        }
                    };
                    dir = Some(match parent.open_dir_nofollow(name) {
                        Ok(dir) => dir,
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {
                            if !create {
                                return Ok(None);
                            }
                            let mut builder = DirBuilder::new();
                            builder.mode(0o700);
                            match parent.create_dir_with(name, &builder) {
                                Ok(()) => (),
                                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
                                Err(err) => return Err(err).context(ACCESS),
                            }
                            parent.open_dir_nofollow(name).context(ACCESS)?
                        }
                        Err(err) => return Err(err).context(ACCESS),
                    });
                }
                Component::CurDir => (),
                _ => bail!("{ACCESS}"),
            }
        }
        let dir = dir.context(ACCESS)?;
        let meta = dir.dir_metadata().context(ACCESS)?;
        ensure!(
            private(&meta, 0o700),
            "Pilsner home must be owned by this user and private for Hub credential storage"
        );
        Ok(Some(dir))
    }

    fn private(meta: &Metadata, permitted: u32) -> bool {
        // SAFETY: geteuid has no arguments and does not mutate process state.
        meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 & !permitted == 0
    }

    fn regular(file: &File) -> Result<Metadata> {
        let meta = file.metadata().context(ACCESS)?;
        ensure!(
            meta.is_file() && meta.nlink() == 1 && private(&meta, 0o600),
            "{ACCESS}"
        );
        Ok(meta)
    }

    fn options() -> OpenOptions {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .follow(FollowSymlinks::No)
            .custom_flags(libc::O_NONBLOCK)
            .mode(0o600);
        options
    }

    fn lock(dir: &Dir) -> Result<std::fs::File> {
        let file = dir
            .open_with(LOCK, options().write(true).create(true))
            .context(ACCESS)?;
        regular(&file)?;
        let file = file.into_std();
        fs2::FileExt::lock_exclusive(&file).context(ACCESS)?;
        Ok(file)
    }

    fn read(dir: &Dir) -> Result<Store> {
        let file = match dir.open_with(NAME, &options()) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Store::default()),
            Err(err) => return Err(err).context(ACCESS),
        };
        ensure!(regular(&file)?.len() <= LIMIT as u64, "{INVALID}");
        let mut bytes = Vec::new();
        file.take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .context(ACCESS)?;
        ensure!(bytes.len() <= LIMIT, "{INVALID}");
        let store: Store =
            serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("{INVALID}"))?;
        ensure!(
            store.version == 1 && store.credentials.len() <= RECORD_LIMIT,
            "{INVALID}"
        );
        let mut known = BTreeSet::new();
        for entry in &store.credentials {
            ensure!(
                origin(&entry.origin).is_ok_and(|v| v == entry.origin)
                    && valid_credential(&entry.credential)
                    && known.insert(entry.origin.as_str()),
                "{INVALID}"
            );
        }
        ensure!(
            store
                .active_origin
                .as_deref()
                .is_none_or(|v| known.contains(v)),
            "{INVALID}"
        );
        Ok(store)
    }

    fn write(dir: &Dir, store: &Store) -> Result<()> {
        let bytes = serde_json::to_vec(store).map_err(|_| anyhow::anyhow!("{INVALID}"))?;
        ensure!(
            bytes.len() < LIMIT,
            "Stored Hub logins exceed the size limit"
        );
        let name = format!(".hub-credentials-{}.tmp", uuid::Uuid::new_v4().simple());
        let mut file = dir
            .open_with(&name, options().write(true).create_new(true))
            .context(ACCESS)?;
        let write = (|| -> Result<()> {
            file.write_all(&bytes).context(ACCESS)?;
            file.write_all(b"\n").context(ACCESS)?;
            file.sync_all().context(ACCESS)?;
            dir.rename(&name, dir, NAME).context(ACCESS)?;
            dir.open(".").context(ACCESS)?.sync_all().context(ACCESS)
        })();
        if write.is_err() {
            let _ = dir.remove_file(&name);
        }
        write
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    const FIRST: &str = "https://one.example";
    const SECOND: &str = "https://two.example";
    const NAME: &str = "hub-credentials.json";

    #[test]
    fn origins_are_separate_and_logout_never_falls_back() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?.join("pilsner");
        assert!(lookup(&home, None)?.is_none());
        assert!(logout(&home)?.is_none());
        assert!(!home.exists());
        save(&home, "https://ONE.example:443/", "first-key")?;
        save(&home, SECOND, "second-key")?;
        assert_eq!(
            lookup(&home, None)?,
            Some((SECOND.into(), "second-key".into()))
        );
        assert_eq!(logout(&home)?, Some(SECOND.into()));
        assert!(lookup(&home, None)?.is_none());
        assert!(lookup(&home, Some(SECOND))?.is_none());
        assert_eq!(
            lookup(&home, Some(FIRST))?,
            Some((FIRST.into(), "first-key".into()))
        );
        assert_eq!(fs::metadata(&home)?.permissions().mode() & 0o777, 0o700);
        for file in [NAME, ".hub-credentials.lock"] {
            assert_eq!(
                fs::metadata(home.join(file))?.permissions().mode() & 0o777,
                0o600
            );
        }
        Ok(())
    }

    #[test]
    fn concurrent_saves_keep_each_origin() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?.join("pilsner");
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|i| {
                    let home = &home;
                    scope.spawn(move || {
                        save(home, &format!("https://hub-{i}.example"), "fixture-key")
                    })
                })
                .collect();
            for worker in workers {
                worker.join().unwrap()?;
            }
            Ok::<_, anyhow::Error>(())
        })?;
        for i in 0..8 {
            assert!(lookup(&home, Some(&format!("https://hub-{i}.example")))?.is_some());
        }
        Ok(())
    }

    #[test]
    fn rejects_symlinks_permissions_and_invalid_files_without_exposing_contents() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let parent = temp.path().canonicalize()?;
        let home = parent.join("pilsner");
        save(&home, FIRST, "fixture-key")?;
        let alias = parent.join("symlink");
        symlink(&home, &alias)?;
        assert!(lookup(&alias, None).is_err());
        fs::set_permissions(&home, fs::Permissions::from_mode(0o755))?;
        assert!(save(&home, SECOND, "fixture-key").is_err());
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
        let file = home.join(NAME);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        assert!(lookup(&home, None).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
        for payload in [
            "fixture-confidential-invalid-data".into(),
            "x".repeat(128 * 1024 + 1),
            r#"{"version":1,"activeOrigin":"https://missing.example","credentials":[]}"#.to_owned(),
        ] {
            fs::write(&file, payload)?;
            let error = lookup(&home, None).unwrap_err().to_string();
            assert_eq!(error, "Stored Hub login data is invalid");
            assert!(save(&home, SECOND, "fixture-key").is_err());
        }
        fs::remove_file(&file)?;
        let target = parent.join("outside");
        fs::write(&target, "outside-fixture")?;
        symlink(&target, &file)?;
        assert!(lookup(&home, None).is_err());
        assert!(save(&home, SECOND, "fixture-key").is_err());
        assert_eq!(fs::read_to_string(target)?, "outside-fixture");
        Ok(())
    }
}
