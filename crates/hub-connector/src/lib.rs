//! Shared worker registration for the connector and the local CLI.
use anyhow::{Context, Result, ensure};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};
use uuid::Uuid;

#[cfg(unix)]
pub mod private;

pub mod status;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub version: u8,
    pub origin: String,
    pub id: Uuid,
    pub name: String,
    pub token: String,
    pub workspaces: BTreeSet<String>,
    #[serde(default, rename = "grantRevision")]
    pub grant_revision: i64,
    #[serde(
        default,
        rename = "pendingWorkspaces",
        skip_serializing_if = "Option::is_none"
    )]
    pub pending_workspaces: Option<BTreeSet<String>>,
}

pub fn origin(raw: &str) -> Result<String> {
    let url = Url::parse(raw).ok().context("invalid Hub origin")?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    ensure!(
        (url.scheme() == "https" || (url.scheme() == "http" && local))
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && !raw.contains('\\')
            && !raw.chars().any(char::is_control),
        "use an HTTPS Hub origin without credentials, path, query or fragment; HTTP requires loopback"
    );
    Ok(url.origin().ascii_serialization())
}

/// Exact identifier shared by guided setup and host-side connector grants.
pub fn setting_id(value: &str) -> bool {
    value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

pub fn validate_grant(name: &str, workspaces: &BTreeSet<String>) -> Result<()> {
    ensure!(
        (1..=64).contains(&name.len())
            && name.as_bytes()[0].is_ascii_lowercase()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b)),
        "Worker name must start with a lowercase letter and use up to 64 lowercase letters, digits, - or _"
    );
    ensure!(
        workspaces.len() <= 100
            && workspaces.iter().all(|v| !v.trim().is_empty()
                && v.len() <= 512
                && !v.chars().any(char::is_control)),
        "Provide up to 100 valid workspace IDs"
    );
    Ok(())
}

impl Registration {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1
                && self.grant_revision >= 0
                && !self.id.is_nil()
                && origin(&self.origin)? == self.origin
                && self.token.len() == 64
                && self.token.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid saved Hub worker registration"
        );
        if let Some(target) = &self.pending_workspaces {
            validate_grant(&self.name, target)?;
        }
        validate_grant(&self.name, &self.workspaces)
    }
}

#[cfg(unix)]
mod local {
    use super::*;
    use cap_std::fs::Dir;
    const FILE: &str = "hub-worker.json";

    #[derive(Serialize, Deserialize, PartialEq, Eq)]
    #[serde(deny_unknown_fields)]
    pub struct Pending {
        pub version: u8,
        pub name: String,
        pub origin: String,
        pub workspaces: BTreeSet<String>,
    }

    #[derive(Deserialize, PartialEq, Eq)]
    #[serde(untagged)]
    pub enum Record {
        Registered(Registration),
        Pending(Pending),
    }

    /// A private registration plus the identity of the file it came from.
    #[derive(PartialEq, Eq)]
    pub struct Snapshot {
        pub record: Record,
        version: private::FileVersion,
    }

    fn read(dir: &Dir) -> Result<Option<Snapshot>> {
        let Some((bytes, version)) = private::read_version(dir, FILE)? else {
            return Ok(None);
        };
        let entry: Record = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("Invalid saved Hub worker registration"))?;
        match &entry {
            Record::Registered(worker) => worker.validate()?,
            Record::Pending(draft) => {
                ensure!(
                    draft.version == 1 && origin(&draft.origin)? == draft.origin,
                    "Invalid pending registration"
                );
                validate_grant(&draft.name, &draft.workspaces)?;
            }
        }
        Ok(Some(Snapshot {
            record: entry,
            version,
        }))
    }

    pub fn record(home: &Path) -> Result<Option<Record>> {
        Ok(snapshot(home)?.map(|saved| saved.record))
    }

    pub fn snapshot(home: &Path) -> Result<Option<Snapshot>> {
        let Some(dir) = private::directory(home, false)? else {
            return Ok(None);
        };
        read(&dir)
    }

    pub fn load(home: &Path) -> Result<Option<Registration>> {
        match record(home)? {
            Some(Record::Registered(active)) if active.pending_workspaces.is_none() => {
                Ok(Some(active))
            }
            Some(Record::Registered(_)) => {
                anyhow::bail!("Hub permission change needs reconciliation")
            }
            Some(Record::Pending(_)) => anyhow::bail!("Hub enrollment needs reconciliation"),
            None => Ok(None),
        }
    }

    pub struct RegistrationGuard {
        dir: Dir,
        _lock: std::fs::File,
    }

    impl RegistrationGuard {
        pub fn acquire(home: &Path) -> Result<Self> {
            let dir = private::directory(home, true)?.context("Missing private Hub directory")?;
            let lock = private::try_lock(&dir, ".hub-worker.lock")?;
            Ok(Self { dir, _lock: lock })
        }

        pub fn current(&self) -> Result<Option<Record>> {
            Ok(self.snapshot()?.map(|saved| saved.record))
        }

        pub fn snapshot(&self) -> Result<Option<Snapshot>> {
            read(&self.dir)
        }

        pub fn reserve(&self, draft: &Pending) -> Result<()> {
            ensure!(
                draft.version == 1 && origin(&draft.origin)? == draft.origin,
                "Invalid pending registration"
            );
            validate_grant(&draft.name, &draft.workspaces)?;
            ensure!(
                self.current()?.is_none(),
                "A Hub worker is already registered"
            );
            private::write(&self.dir, FILE, draft)
        }

        pub fn save(&self, worker: &Registration) -> Result<()> {
            worker.validate()?;
            ensure!(
                matches!(self.current()?, Some(Record::Pending(draft))
                if draft.name == worker.name && draft.origin == worker.origin && draft.workspaces == worker.workspaces),
                "Hub enrollment reservation changed"
            );
            private::write(&self.dir, FILE, worker)
        }

        pub fn update_grant(&self, before: &Registration, after: &Registration) -> Result<()> {
            after.validate()?;
            ensure!(
                before.id == after.id
                    && before.name == after.name
                    && before.origin == after.origin
                    && before.token == after.token
                    && matches!(self.current()?,
                    Some(Record::Registered(current)) if &current == before),
                "Hub worker changed"
            );
            private::write(&self.dir, FILE, after)
        }

        pub fn remove(&self, worker: &Record) -> Result<()> {
            ensure!(
                self.current()?.as_ref() == Some(worker),
                "Hub registration changed"
            );
            self.unlink()
        }

        pub fn remove_snapshot(&self, worker: &Snapshot) -> Result<()> {
            ensure!(
                self.snapshot()?.as_ref() == Some(worker),
                "Hub registration changed"
            );
            self.unlink()
        }

        fn unlink(&self) -> Result<()> {
            self.dir
                .remove_file(FILE)
                .context("Could not remove the Hub worker registration")?;
            self.dir.open(".")?.sync_all()?;
            Ok(())
        }
    }
}

#[cfg(unix)]
pub use local::{Pending, Record, RegistrationGuard, Snapshot, load, record, snapshot};

#[cfg(not(unix))]
pub fn load(_home: &Path) -> Result<Option<Registration>> {
    anyhow::bail!("Private Hub worker storage is unavailable on this platform")
}
