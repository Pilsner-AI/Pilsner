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
pub(super) async fn logout(home: &Path, _: Option<bool>) -> Result<(Option<String>, bool)> {
    lookup(home, None).map(|_| (None, false))
}

#[cfg(unix)]
mod private {
    use super::super::http::origin;
    use super::{Path, Result};
    use anyhow::{Context, ensure};
    use cap_std::fs::Dir;
    use pilsner_hub_connector::private::{self, directory};
    use serde::{Deserialize, Serialize};
    use std::{collections::BTreeSet, io};

    const NAME: &str = "hub-credentials.json";
    const LOCK: &str = ".hub-credentials.lock";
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
        let _guard = private::lock(&dir, LOCK)?;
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
        private::write(&dir, NAME, &store)
    }

    pub(in crate::hub) async fn logout(
        home: &Path,
        disconnect: Option<bool>,
    ) -> Result<(Option<String>, bool)> {
        let Some(dir) = directory(home, false)? else {
            return Ok((None, false));
        };
        if matches!(dir.symlink_metadata(NAME), Err(err) if err.kind() == io::ErrorKind::NotFound) {
            return Ok((None, false));
        }
        // Keep the selected login stable through revocation. A failed disconnect
        // must leave both the login and the worker available for retry.
        let _guard = private::lock(&dir, LOCK)?;
        let mut store = read(&dir)?;
        let Some(origin) = store.active_origin.take() else {
            return Ok((None, false));
        };
        let disconnected = match disconnect {
            Some(force) => {
                super::super::connection::disconnect_matching(home, &origin, force).await?
            }
            None => false,
        };
        store.credentials.retain(|entry| entry.origin != origin);
        private::write(&dir, NAME, &store)?;
        Ok((Some(origin), disconnected))
    }

    fn valid_credential(value: &str) -> bool {
        !value.is_empty() && value.len() <= 1024 && value.bytes().all(|b| b.is_ascii_graphic())
    }

    fn read(dir: &Dir) -> Result<Store> {
        let Some(bytes) = private::read(dir, NAME).context(INVALID)? else {
            return Ok(Store::default());
        };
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

    #[tokio::test]
    async fn origins_are_separate_and_logout_never_falls_back() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?.join("pilsner");
        assert!(lookup(&home, None)?.is_none());
        assert_eq!(logout(&home, Some(false)).await?, (None, false));
        assert!(!home.exists());
        save(&home, "https://ONE.example:443/", "first-key")?;
        save(&home, SECOND, "second-key")?;
        assert_eq!(
            lookup(&home, None)?,
            Some((SECOND.into(), "second-key".into()))
        );
        assert_eq!(logout(&home, None).await?, (Some(SECOND.into()), false));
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
