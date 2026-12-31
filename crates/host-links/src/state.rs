use crate::{
    LinkClient, MetadataPatch, RelayEndpoint, Scope,
    metadata::{MAX_METADATA_BYTES, decode as decode_metadata},
    protocol::{Invitation, check_name, new_secret, valid_id, valid_secret},
};
use anyhow::{Context, Result, ensure};
use pilsner_relay::protected;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

mod registration;
pub use registration::RegistrationSummary;

/// An untrusted invitation parsed without dialing or touching a registry.
/// Only the non-secret destination fields are available for owner review.
pub struct PairingReview(Invitation);

impl PairingReview {
    pub fn parse(token: &str) -> Result<Self> {
        let invite = Invitation::decode(token)?;
        let remaining = invite.expires.saturating_sub(now()?);
        ensure!(
            (1..=MAX_TTL.as_secs() as i64).contains(&remaining),
            "invalid invitation expiry"
        );
        Ok(Self(invite))
    }

    pub fn server_id(&self) -> &str {
        &self.0.host_id
    }

    pub fn relay_origin(&self) -> String {
        self.0.relay.origin()
    }

    pub fn expires_ms(&self) -> i64 {
        self.0.expires.saturating_mul(1000)
    }
}

const MAX_LABELS: i64 = 1024;
const MAX_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const OBSERVATION_TTL_MS: i64 = 60_000;
const OBSERVATION_REFRESH_MS: i64 = 5_000;
const REGISTRY_VERSION: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    pub granted_at: i64,
    pub revoked_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegisteredHost {
    pub id: String,
    pub relay: RelayEndpoint,
    pub device_id: String,
    pub scope: Scope,
    pub label: Option<String>,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HostDetails {
    #[serde(flatten)]
    pub registration: RegisteredHost,
    pub metadata: BTreeMap<String, String>,
}

/// Credential-free view of a registration, suitable for host discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub id: String,
    pub label: Option<String>,
    pub status: Option<Reachability>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reachability {
    RecentlyReachable,
    RecentAttemptFailed,
    Disabled,
}

impl Reachability {
    fn recent(status: Option<i64>, at: Option<i64>, now: i64) -> Option<Self> {
        let age = now.checked_sub(at?)?;
        if !(0..OBSERVATION_TTL_MS).contains(&age) {
            return None;
        }
        match status? {
            1 => Some(Self::RecentlyReachable),
            2 => Some(Self::RecentAttemptFailed),
            _ => None,
        }
    }

    fn stored(self) -> i64 {
        match self {
            Self::RecentlyReachable => 1,
            Self::RecentAttemptFailed => 2,
            Self::Disabled => 3,
        }
    }
}

#[derive(Clone)]
pub struct Owner {
    state: Arc<OwnerState>,
}

struct OwnerState {
    id: String,
    public: [u8; 32],
    private: [u8; 32],
    db: Mutex<Connection>,
}

pub struct Registry {
    db: Arc<Mutex<Connection>>,
    private_dir: PathBuf,
}

pub(crate) struct Observation {
    db: Arc<Mutex<Connection>>,
    id: String,
    device_id: String,
}

impl Observation {
    pub(crate) fn record(&self, status: Reachability) {
        // Observation writes cannot change the outcome of an authenticated action.
        if let Ok(at) = observation_time() {
            let _ = self.record_at(status, at);
        }
    }

    pub(crate) fn ensure_enabled(&self) -> Result<()> {
        let db = lock(&self.db)?;
        ensure_enabled(&db, &self.id, &self.device_id)
    }

    fn record_at(&self, status: Reachability, at: i64) -> Result<()> {
        let db = lock(&self.db)?;
        // Parallel monitors share a registration. An unchanged heartbeat
        // within the refresh interval does not need a SQLite writer lock.
        let recent = at.saturating_sub(OBSERVATION_REFRESH_MS);
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM hosts WHERE id=?1 AND device_id=?2
             AND enabled=1 AND observation=?3 AND observed_at>?4)",
            params![self.id, self.device_id, status.stored(), recent],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        // A device ID identifies one grant. Requests using old credentials
        // must not update a removed or re-paired registration.
        db.execute(
            "UPDATE hosts SET observation=?1, observed_at=?2
             WHERE id=?3 AND device_id=?4 AND enabled=1 AND (observed_at IS NULL OR observed_at<=?2)
               AND (observation IS NOT ?1 OR observed_at IS NULL OR observed_at<=?5)",
            params![status.stored(), at, self.id, self.device_id, recent],
        )?;
        Ok(())
    }
}

pub(crate) struct SavedHost {
    pub(crate) info: RegisteredHost,
    pub(crate) key: [u8; 32],
    pub(crate) secret: String,
}

fn lock(db: &Mutex<Connection>) -> Result<MutexGuard<'_, Connection>> {
    db.lock()
        .map_err(|_| anyhow::anyhow!("host link database lock failed"))
}

pub(crate) fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

fn observation_time() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn check_label(label: Option<&str>) -> Result<()> {
    ensure!(
        label.is_none_or(|label| {
            !label.trim().is_empty() && label.len() <= 256 && !label.chars().any(char::is_control)
        }),
        "invalid destination label"
    );
    Ok(())
}

fn digest(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

fn database(dir: &Path, name: &str) -> Result<Connection> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(dir) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e).context("create private host link directory (parent must exist)"),
    }
    private_directory(&fs::symlink_metadata(dir)?)?;
    let path = dir.join(name);
    let mut open = OpenOptions::new();
    open.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    match open.open(&path) {
        Ok(_) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    private_database(&fs::symlink_metadata(&path)?)?;
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.pragma_update(None, "trusted_schema", false)?;
    db.pragma_update(None, "secure_delete", true)?;
    Ok(db)
}

fn private_directory(info: &fs::Metadata) -> Result<()> {
    ensure!(info.is_dir(), "host link directory cannot be a symlink");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            info.permissions().mode() & 0o077 == 0,
            "host link directory must be private (mode 0700)"
        );
    }
    Ok(())
}

fn private_database(info: &fs::Metadata) -> Result<()> {
    ensure!(info.is_file(), "host link database must be a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            info.permissions().mode() & 0o077 == 0,
            "host link database must be private (mode 0600)"
        );
    }
    Ok(())
}

fn registration_lock(private_dir: &Path) -> Result<File> {
    let directory = fs::symlink_metadata(private_dir)?;
    private_directory(&directory)?;
    let path = private_dir.join("registry-registration.lock");
    let mut create = OpenOptions::new();
    create.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        create.mode(0o600);
    }
    let file = match create.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            private_database(&fs::symlink_metadata(&path)?)?;
            OpenOptions::new().read(true).write(true).open(&path)?
        }
        Err(error) => return Err(error.into()),
    };
    let opened = file.metadata()?;
    let named = fs::symlink_metadata(&path)?;
    private_database(&opened)?;
    private_database(&named)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            opened.ino() == named.ino()
                && opened.dev() == named.dev()
                && opened.nlink() == 1
                && opened.uid() == directory.uid(),
            "invalid host registration lock file"
        );
    }
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            anyhow::bail!(
                "another host registration is in progress; retry with the same invitation"
            )
        }
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn initialize(db: &mut Connection, schema: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(version <= 1, "host link database requires a newer Pilsner");
    if version == 0 {
        tx.execute_batch(schema)?;
        tx.pragma_update(None, "user_version", 1)?;
    }
    tx.commit()?;
    Ok(())
}

impl Owner {
    pub fn open(private_dir: &Path, server_id: &str) -> Result<Self> {
        valid_id(server_id)?;
        let mut db = database(private_dir, "owner.db")?;
        initialize(&mut db,
            "CREATE TABLE identity (singleton INTEGER PRIMARY KEY CHECK(singleton=1), id TEXT NOT NULL, public BLOB NOT NULL, secret BLOB NOT NULL);
             CREATE TABLE invites (digest BLOB PRIMARY KEY, relay TEXT NOT NULL, scope TEXT NOT NULL, expires INTEGER NOT NULL);
             CREATE TABLE devices (id TEXT PRIMARY KEY, name TEXT NOT NULL, digest BLOB UNIQUE NOT NULL,
                 scope TEXT NOT NULL, granted_at INTEGER NOT NULL, revoked_at INTEGER);"
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous = tx
            .query_row(
                "SELECT id,public,secret FROM identity WHERE singleton=1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                    ))
                },
            )
            .optional()?;
        let (public, private) = if let Some((id, public, private)) = previous {
            ensure!(
                id == server_id,
                "owner link store belongs to a different host"
            );
            (public, private)
        } else {
            let keys = protected::generate_identity()?;
            tx.execute(
                "INSERT INTO identity VALUES (1,?1,?2,?3)",
                params![server_id, keys.public, keys.private],
            )?;
            (keys.public, keys.private)
        };
        tx.commit()?;
        Ok(Self {
            state: Arc::new(OwnerState {
                id: server_id.to_owned(),
                public: public
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid stored public key"))?,
                private: private
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid stored secret key"))?,
                db: Mutex::new(db),
            }),
        })
    }

    pub fn server_id(&self) -> &str {
        &self.state.id
    }

    pub(crate) fn private_key(&self) -> &[u8; 32] {
        &self.state.private
    }

    /// Explicit local action. The token is a bearer invitation; share it privately.
    pub fn invite(&self, relay: &RelayEndpoint, scope: Scope, ttl: Duration) -> Result<String> {
        ensure!(
            (Duration::from_secs(1)..=MAX_TTL).contains(&ttl),
            "invitation lifetime must be 1 second to 7 days"
        );
        let now = now()?;
        let invitation = Invitation {
            host_id: self.state.id.clone(),
            relay: relay.clone(),
            key: self.state.public,
            expires: now + ttl.as_secs() as i64,
            secret: new_secret(),
        };
        let mut db = lock(&self.state.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM invites WHERE expires<=?1", [now])?;
        let count: i64 = tx.query_row("SELECT count(*) FROM invites", [], |r| r.get(0))?;
        ensure!(count < MAX_LABELS, "too many active invitations");
        tx.execute(
            "INSERT INTO invites VALUES (?1,?2,?3,?4)",
            params![
                digest(&invitation.secret).as_slice(),
                relay.to_string(),
                scope.name(),
                invitation.expires
            ],
        )?;
        tx.commit()?;
        invitation.encode()
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        let db = lock(&self.state.db)?;
        let mut q = db.prepare(
            "SELECT id,name,scope,granted_at,revoked_at FROM devices ORDER BY granted_at,id",
        )?;
        let mut rows = q.query([])?;
        let mut devices = Vec::new();
        while let Some(row) = rows.next()? {
            devices.push(Device {
                id: row.get(0)?,
                name: row.get(1)?,
                scope: Scope::from_name(&row.get::<_, String>(2)?)?,
                granted_at: row.get(3)?,
                revoked_at: row.get(4)?,
            });
        }
        Ok(devices)
    }

    pub fn revoke(&self, device_id: &str) -> Result<bool> {
        valid_id(device_id)?;
        let db = lock(&self.state.db)?;
        Ok(db.execute(
            "UPDATE devices SET revoked_at=?1 WHERE id=?2 AND revoked_at IS NULL",
            params![now()?, device_id],
        )? != 0)
    }

    pub(crate) fn redeem(
        &self,
        endpoint: &RelayEndpoint,
        secret: &str,
        name: &str,
        expected_scope: Option<Scope>,
    ) -> Result<(String, String, Scope)> {
        check_name(name)?;
        ensure!(valid_secret(secret), "invalid or expired invitation");
        let now = now()?;
        let mut db = lock(&self.state.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope: String = tx
            .query_row(
                "DELETE FROM invites WHERE digest=?1 AND expires>?2 AND relay=?3
                 AND (?4 IS NULL OR scope=?4) RETURNING scope",
                params![
                    digest(secret).as_slice(),
                    now,
                    endpoint.to_string(),
                    expected_scope.map(Scope::name)
                ],
                |r| r.get(0),
            )
            .optional()?
            .context("invalid or expired invitation")?;
        let scope = Scope::from_name(&scope)?;
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM devices WHERE revoked_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        ensure!(count < MAX_LABELS, "device quota reached");
        let id = format!("dev_{}", Uuid::new_v4().simple());
        let secret = new_secret();
        tx.execute(
            "INSERT INTO devices VALUES (?1,?2,?3,?4,?5,NULL)",
            params![id, name, digest(&secret).as_slice(), scope.name(), now],
        )?;
        tx.commit()?;
        Ok((id, secret, scope))
    }

    pub(crate) fn authenticate(&self, id: &str, secret: &str) -> Result<Scope> {
        ensure!(
            valid_id(id).is_ok() && valid_secret(secret),
            "device link denied"
        );
        let db = lock(&self.state.db)?;
        let scope: String = db
            .query_row(
                "SELECT scope FROM devices WHERE id=?1 AND digest=?2 AND revoked_at IS NULL",
                params![id, digest(secret).as_slice()],
                |r| r.get(0),
            )
            .optional()?
            .context("device link denied")?;
        Scope::from_name(&scope)
    }

    pub(crate) fn active(&self, id: &str) -> Result<bool> {
        let db = lock(&self.state.db)?;
        Ok(db
            .prepare("SELECT 1 FROM devices WHERE id=?1 AND revoked_at IS NULL")?
            .exists([id])?)
    }

    /// Recheck a previously authenticated grant before admitting work.
    pub fn active_with_scope(&self, id: &str, scope: Scope) -> Result<bool> {
        let db = lock(&self.state.db)?;
        Ok(db
            .prepare_cached(
                "SELECT 1 FROM devices WHERE id=?1 AND scope=?2 AND revoked_at IS NULL",
            )?
            .exists(params![id, scope.name()])?)
    }
}

fn read_registry(private_dir: &Path) -> Result<Option<(Connection, u32)>> {
    let metadata = match fs::symlink_metadata(private_dir) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    private_directory(&metadata)?;
    let path = private_dir.join("registry.db");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    private_database(&metadata)?;
    let open = |mode| -> rusqlite::Result<(Connection, u32)> {
        let db = Connection::open_with_flags(&path, mode | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.pragma_update(None, "trusted_schema", false)?;
        db.pragma_update(None, "query_only", true)?;
        let version = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        Ok((db, version))
    };
    let (db, version) = match open(OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Err(error)
            if error.sqlite_error().is_some_and(|e| {
                e.extended_code.get() == rusqlite::ffi::SQLITE_READONLY_ROLLBACK
            }) =>
        {
            // A crash during a reachability update can leave a hot journal.
            // Let SQLite roll it back, without creating or migrating a registry.
            private_directory(&fs::symlink_metadata(private_dir)?)?;
            private_database(&fs::symlink_metadata(&path)?)?;
            drop(open(OpenFlags::SQLITE_OPEN_READ_WRITE)?);
            open(OpenFlags::SQLITE_OPEN_READ_ONLY)?
        }
        result => result?,
    };
    ensure!(
        (1..=REGISTRY_VERSION).contains(&version),
        "unsupported host registry schema"
    );
    Ok(Some((db, version)))
}

impl Registry {
    /// Discover paired destinations without selecting credentials, creating a
    /// registry, or dialing any host. Older registries have no label or evidence.
    pub fn destinations(private_dir: &Path) -> Result<Vec<Destination>> {
        let Some((db, version)) = read_registry(private_dir)? else {
            return Ok(Vec::new());
        };
        let sql = match version {
            1 => "SELECT id,NULL,NULL,NULL,1 FROM hosts ORDER BY id",
            2 | 3 => "SELECT id,label,observation,observed_at,1 FROM hosts ORDER BY id",
            _ => "SELECT id,label,observation,observed_at,enabled FROM hosts ORDER BY id",
        };
        let mut query = db.prepare(sql)?;
        let mut rows = query.query([])?;
        let now = observation_time().ok();
        let mut hosts = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            valid_id(&id)?;
            let label: Option<String> = row.get(1)?;
            check_label(label.as_deref())?;
            let (status, at) = (row.get(2)?, row.get(3)?);
            let status = if row.get::<_, bool>(4)? {
                now.and_then(|now| Reachability::recent(status, at, now))
            } else {
                Some(Reachability::Disabled)
            };
            hosts.push(Destination { id, label, status });
            ensure!(
                hosts.len() <= MAX_LABELS as usize,
                "host registry limit exceeded"
            );
        }
        Ok(hosts)
    }

    pub fn destination_ids(private_dir: &Path) -> Result<Vec<String>> {
        Ok(Self::destinations(private_dir)?
            .into_iter()
            .filter(|host| host.status != Some(Reachability::Disabled))
            .map(|host| host.id)
            .collect())
    }

    pub fn open(private_dir: &Path) -> Result<Self> {
        let mut db = database(private_dir, "registry.db")?;
        // Avoid reserving the writer for every concurrent paired connection.
        if db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?
            != REGISTRY_VERSION
        {
            Self::migrate(&mut db)?;
        }
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            private_dir: private_dir.canonicalize()?,
        })
    }

    fn migrate(db: &mut Connection) -> Result<()> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version <= REGISTRY_VERSION,
            "host registry requires a newer Pilsner"
        );
        if version == 0 {
            let empty: bool = tx.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
                [],
                |row| row.get(0),
            )?;
            ensure!(empty, "unversioned host registry is not empty");
            tx.execute_batch(include_str!("state/registry-v4.sql"))?;
        } else if version < REGISTRY_VERSION {
            Self::upgrade_registry(&tx, version)?;
        }
        if version < REGISTRY_VERSION {
            tx.pragma_update(None, "user_version", REGISTRY_VERSION)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn upgrade_registry(tx: &rusqlite::Transaction<'_>, version: u32) -> Result<()> {
        if version < 2 {
            tx.execute_batch(
                "ALTER TABLE hosts ADD COLUMN label TEXT;
                 ALTER TABLE hosts ADD COLUMN observation INTEGER;
                 ALTER TABLE hosts ADD COLUMN observed_at INTEGER;",
            )?;
        }
        if version < 3 {
            tx.execute_batch("ALTER TABLE hosts ADD COLUMN metadata TEXT NOT NULL DEFAULT '{}';")?;
        }
        if version < 4 {
            tx.execute_batch("ALTER TABLE hosts ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1));")?;
        }
        Ok(())
    }

    /// List local registrations without creating or migrating the registry.
    pub fn list(private_dir: &Path) -> Result<Vec<RegisteredHost>> {
        let Some((db, version)) = read_registry(private_dir)? else {
            return Ok(Vec::new());
        };
        read_hosts(&db, version)
    }

    pub fn hosts(&self) -> Result<Vec<RegisteredHost>> {
        let db = lock(&self.db)?;
        read_hosts(&db, REGISTRY_VERSION)
    }

    /// Read an existing registration without creating or upgrading its registry.
    pub fn inspect(private_dir: &Path, id: &str) -> Result<Option<HostDetails>> {
        valid_id(id)?;
        let Some((db, version)) = read_registry(private_dir)? else {
            return Ok(None);
        };
        read_details(&db, version, id)
    }

    /// Edit only local display information. The transaction reads and writes the same snapshot.
    pub fn update(
        &self,
        id: &str,
        label: Option<Option<&str>>,
        patch: MetadataPatch,
    ) -> Result<Option<HostDetails>> {
        valid_id(id)?;
        if let Some(label) = label {
            check_label(label)?;
        }
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut details) = read_details(&tx, REGISTRY_VERSION, id)? else {
            return Ok(None);
        };
        if let Some(label) = label {
            details.registration.label = label.map(str::to_owned);
        }
        let encoded = patch.apply(&mut details.metadata)?;
        let before = registration::directory_budget(&tx)?;
        tx.execute(
            "UPDATE hosts SET label=?1,metadata=?2 WHERE id=?3",
            params![details.registration.label, encoded, id],
        )?;
        registration::check_directory_change(&tx, before)?;
        tx.commit()?;
        Ok(Some(details))
    }

    pub fn set_label(&self, id: &str, label: Option<&str>) -> Result<bool> {
        valid_id(id)?;
        check_label(label)?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = registration::directory_budget(&tx)?;
        let updated = tx.execute("UPDATE hosts SET label=?1 WHERE id=?2", params![label, id])? != 0;
        if updated {
            registration::check_directory_change(&tx, before)?;
        }
        tx.commit()?;
        Ok(updated)
    }

    pub fn remove(&self, id: &str) -> Result<bool> {
        valid_id(id)?;
        let db = lock(&self.db)?;
        Ok(db.execute("DELETE FROM hosts WHERE id=?1", [id])? != 0)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<Option<HostDetails>> {
        valid_id(id)?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(mut details) = read_details(&tx, REGISTRY_VERSION, id)? else {
            return Ok(None);
        };
        if details.registration.enabled != enabled {
            let before = registration::directory_budget(&tx)?;
            tx.execute(
                "UPDATE hosts SET enabled=?1,observation=NULL,observed_at=NULL WHERE id=?2",
                params![enabled, id],
            )?;
            registration::check_directory_change(&tx, before)?;
            details.registration.enabled = enabled;
        }
        tx.commit()?;
        Ok(Some(details))
    }

    /// Remove the local registration and return its previous details.
    pub fn remove_registration(&self, id: &str) -> Result<Option<HostDetails>> {
        valid_id(id)?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let details = read_details(&tx, REGISTRY_VERSION, id)?;
        if details.is_some() {
            tx.execute("DELETE FROM hosts WHERE id=?1", [id])?;
        }
        tx.commit()?;
        Ok(details)
    }

    pub async fn pair(&self, token: &str, device_name: &str) -> Result<RegisteredHost> {
        self.pair_with_label(token, device_name, None).await
    }

    /// Pair a device and optionally set a local display label for the destination.
    /// Re-pairing without a label preserves any existing label.
    pub async fn pair_with_label(
        &self,
        token: &str,
        device_name: &str,
        label: Option<&str>,
    ) -> Result<RegisteredHost> {
        self.register(
            &Invitation::decode(token)?,
            device_name,
            label,
            None,
            |_| Ok(()),
        )
        .await
    }

    /// Redeem a one-time invitation and save a new host and its display information.
    /// An existing registration must be updated or re-paired explicitly.
    pub async fn add(
        &self,
        token: &str,
        device_name: &str,
        label: Option<&str>,
        patch: MetadataPatch,
    ) -> Result<HostDetails> {
        let mut metadata = BTreeMap::new();
        let encoded = patch.apply(&mut metadata)?;
        let registration = self
            .register(
                &Invitation::decode(token)?,
                device_name,
                label,
                Some(&encoded),
                |_| Ok(()),
            )
            .await?;
        Ok(HostDetails {
            registration,
            metadata,
        })
    }

    async fn register(
        &self,
        invite: &Invitation,
        device_name: &str,
        label: Option<&str>,
        new_metadata: Option<&str>,
        check: impl Fn(&str) -> Result<()>,
    ) -> Result<RegisteredHost> {
        check_name(device_name)?;
        check_label(label)?;
        ensure!(invite.expires > now()?, "invitation has expired");
        // Keep this inode in place. The OS releases its lock on close or process exit,
        // and no SQLite transaction needs to live across redemption.
        let directory = self.private_dir.clone();
        let _admission =
            tokio::task::spawn_blocking(move || registration_lock(&directory)).await??;
        {
            let mut db = lock(&self.db)?;
            let tx = db.transaction()?;
            check_registration(&tx, invite, new_metadata.is_some())?;
            registration::check_pair_budget(&tx, &invite.host_id, label, new_metadata)?;
            tx.commit()?;
        }
        ensure!(invite.expires > now()?, "invitation has expired");
        check(&invite.host_id)?;
        let mut saved = LinkClient::redeem(invite, device_name, None).await?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_registration(&tx, invite, new_metadata.is_some())?;
        let before = registration::directory_budget(&tx)?;
        saved.info.label = tx.query_row(
            "INSERT INTO hosts(id,relay,key,device_id,scope,secret,label,metadata)
             VALUES (?1,?2,?3,?4,?5,?6,?7,COALESCE(?8,'{}'))
             ON CONFLICT(id) DO UPDATE SET relay=excluded.relay,device_id=excluded.device_id,
                scope=excluded.scope,secret=excluded.secret,label=COALESCE(excluded.label,hosts.label),
                observation=NULL,observed_at=NULL
             WHERE ?8 IS NULL
             RETURNING label",
            params![saved.info.id,saved.info.relay.to_string(),saved.key.as_slice(),saved.info.device_id,
                saved.info.scope.name(),saved.secret,label,new_metadata],
            |row| row.get(0),
        )?;
        registration::check_directory_change(&tx, before)?;
        check(&saved.info.id)?;
        tx.commit()?;
        Ok(saved.info)
    }

    /// Replace local device credentials with an owner-issued grant of exactly the
    /// same scope. The destination identity, endpoint, label, and metadata stay pinned.
    pub async fn rotate_connection(
        &self,
        id: &str,
        token: &str,
        device_name: &str,
    ) -> Result<HostDetails> {
        valid_id(id)?;
        check_name(device_name)?;
        let invite = Invitation::decode(token)?;
        ensure!(invite.host_id == id, "invitation names a different host");
        ensure!(invite.expires > now()?, "invitation has expired");
        let directory = self.private_dir.clone();
        let _admission =
            tokio::task::spawn_blocking(move || registration_lock(&directory)).await??;
        let previous = {
            let db = lock(&self.db)?;
            load_enabled_host(&db, id)?
        };
        ensure!(
            previous.key == invite.key,
            "invitation has a different pinned host key"
        );
        ensure!(
            previous.info.relay == invite.relay,
            "invitation uses a different pinned relay endpoint"
        );
        let next = LinkClient::redeem(&invite, device_name, Some(previous.info.scope)).await?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_enabled(&tx, id, &previous.info.device_id)?;
        tx.execute(
            "UPDATE hosts SET device_id=?2,secret=?3,observation=NULL,observed_at=NULL WHERE id=?1",
            params![id, next.info.device_id, next.secret],
        )?;
        let result = read_details(&tx, REGISTRY_VERSION, id)?.context("unknown registered host")?;
        tx.commit()?;
        Ok(result)
    }

    /// Authorize a distinct destination, without sending the old device grant
    /// or allowing its access level to change. Ordinary rotation never calls this.
    pub async fn replace_destination(
        &self,
        id: &str,
        review: PairingReview,
        device_name: &str,
    ) -> Result<HostDetails> {
        valid_id(id)?;
        check_name(device_name)?;
        let invite = review.0;
        ensure!(
            invite.host_id != id,
            "replacement requires a different host ID"
        );
        let directory = self.private_dir.clone();
        let _admission =
            tokio::task::spawn_blocking(move || registration_lock(&directory)).await??;
        let previous = {
            let mut db = lock(&self.db)?;
            let tx = db.transaction()?;
            let previous = load_enabled_host(&tx, id)?;
            let before = registration::directory_budget(&tx)?;
            // Check collision and size before spending a one-use invitation.
            ensure!(
                tx.execute(
                    "UPDATE OR IGNORE hosts SET id=?2 WHERE id=?1",
                    params![id, invite.host_id]
                )? == 1,
                "destination is already registered"
            );
            registration::check_directory_change(&tx, before)?;
            tx.rollback()?;
            previous
        };
        ensure!(invite.expires > now()?, "invitation has expired");
        let next = LinkClient::redeem(&invite, device_name, Some(previous.info.scope)).await?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_enabled(&tx, id, &previous.info.device_id)?;
        let before = registration::directory_budget(&tx)?;
        ensure!(
            tx.execute(
                "UPDATE OR IGNORE hosts SET id=?2,relay=?3,key=?4,device_id=?5,secret=?6,
             observation=NULL,observed_at=NULL WHERE id=?1",
                params![
                    id,
                    next.info.id,
                    next.info.relay.to_string(),
                    next.key.as_slice(),
                    next.info.device_id,
                    next.secret
                ],
            )? == 1,
            "destination is already registered"
        );
        registration::check_directory_change(&tx, before)?;
        let result =
            read_details(&tx, REGISTRY_VERSION, &next.info.id)?.context("replacement not saved")?;
        tx.commit()?;
        Ok(result)
    }

    pub async fn connect(&self, id: &str) -> Result<LinkClient> {
        valid_id(id)?;
        let saved = {
            let db = lock(&self.db)?;
            load_enabled_host(&db, id)?
        };
        self.connect_saved(saved).await
    }

    async fn connect_saved(&self, saved: SavedHost) -> Result<LinkClient> {
        let observation = Observation {
            db: self.db.clone(),
            id: saved.info.id.clone(),
            device_id: saved.info.device_id.clone(),
        };
        LinkClient::authenticate(saved, observation).await
    }
}

fn read_details(db: &Connection, version: u32, id: &str) -> Result<Option<HostDetails>> {
    let sql = match version {
        1 => "SELECT id,relay,device_id,scope,NULL,1,'{}' FROM hosts WHERE id=?1",
        2 => "SELECT id,relay,device_id,scope,label,1,'{}' FROM hosts WHERE id=?1",
        3 => {
            "SELECT id,relay,device_id,scope,label,1,
                 CASE WHEN length(CAST(metadata AS BLOB))<=?2 THEN metadata END
              FROM hosts WHERE id=?1"
        }
        _ => {
            "SELECT id,relay,device_id,scope,label,enabled,
                 CASE WHEN length(CAST(metadata AS BLOB))<=?2 THEN metadata END
              FROM hosts WHERE id=?1"
        }
    };
    let mut query = db.prepare(sql)?;
    let mut rows = if version < 3 {
        query.query([id])?
    } else {
        query.query(params![id, MAX_METADATA_BYTES as i64])?
    };
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let registration = host_info(row)?;
    check_label(registration.label.as_deref())?;
    let metadata = decode_metadata(row.get(6)?)?;
    Ok(Some(HostDetails {
        registration,
        metadata,
    }))
}

fn read_hosts(db: &Connection, version: u32) -> Result<Vec<RegisteredHost>> {
    let sql = match version {
        1 => "SELECT id,relay,device_id,scope,NULL,1 FROM hosts ORDER BY id",
        2 | 3 => "SELECT id,relay,device_id,scope,label,1 FROM hosts ORDER BY id",
        _ => "SELECT id,relay,device_id,scope,label,enabled FROM hosts ORDER BY id",
    };
    let mut query = db.prepare(sql)?;
    let mut rows = query.query([])?;
    let mut hosts = Vec::new();
    while let Some(row) = rows.next()? {
        hosts.push(host_info(row)?);
    }
    Ok(hosts)
}

fn host_info(row: &rusqlite::Row<'_>) -> Result<RegisteredHost> {
    Ok(RegisteredHost {
        id: row.get(0)?,
        relay: RelayEndpoint::parse(&row.get::<_, String>(1)?)?,
        device_id: row.get(2)?,
        scope: Scope::from_name(&row.get::<_, String>(3)?)?,
        label: row.get(4)?,
        enabled: row.get(5)?,
    })
}

fn load_enabled_host(db: &Connection, id: &str) -> Result<SavedHost> {
    let mut query = db.prepare(
        "SELECT id,relay,device_id,scope,label,enabled,key,secret FROM hosts WHERE id=?1",
    )?;
    let mut rows = query.query([id])?;
    let row = rows.next()?.context("unknown registered host")?;
    ensure!(row.get::<_, bool>(5)?, "registered host is disabled");
    Ok(SavedHost {
        info: host_info(row)?,
        key: row
            .get::<_, Vec<u8>>(6)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid stored host key"))?,
        secret: row.get(7)?,
    })
}

fn ensure_enabled(db: &Connection, id: &str, device_id: &str) -> Result<()> {
    let (enabled, same_device): (bool, bool) = db
        .query_row(
            "SELECT enabled,device_id=?2 FROM hosts WHERE id=?1",
            params![id, device_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .context("unknown registered host")?;
    ensure!(same_device, "host registration changed");
    ensure!(enabled, "registered host is disabled");
    Ok(())
}

fn check_registration(db: &Connection, invite: &Invitation, new_only: bool) -> Result<()> {
    let saved = db
        .query_row(
            "SELECT enabled,key FROM hosts WHERE id=?1",
            [&invite.host_id],
            |r| Ok((r.get::<_, bool>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    if let Some((enabled, key)) = saved {
        ensure!(enabled, "registered host is disabled");
        ensure!(
            key == invite.key,
            "host key changed; remove and verify the existing host before replacing its pin"
        );
        ensure!(
            !new_only,
            "host is already registered; use host update or host pair"
        );
    }
    let count: i64 = db.query_row(
        "SELECT count(*) FROM hosts WHERE id!=?1",
        [&invite.host_id],
        |row| row.get(0),
    )?;
    ensure!(count < MAX_LABELS, "host registry limit reached");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "spawned by directory_recovers_interrupted_observation"]
    fn interrupted_observation_child() {
        let file = std::env::var_os("PILSNER_TEST_LINK_ROLLBACK").unwrap();
        let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        db.execute_batch(
            "PRAGMA synchronous=FULL;
             BEGIN IMMEDIATE;
             UPDATE hosts SET enabled=0, observation=1, observed_at=12345;",
        )
        .unwrap();
        // Flush the dirty page before exiting without running SQLite's destructors.
        db.cache_flush().unwrap();
        std::process::exit(42);
    }

    #[test]
    fn directory_recovers_interrupted_observation() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("links");
        let registry = Registry::open(&dir).unwrap();
        lock(&registry.db).unwrap().execute_batch(
            "INSERT INTO hosts (id,relay,key,device_id,scope,secret) VALUES
             ('srv_fixture','ws://127.0.0.1:1/ws',zeroblob(32),'dev_fixture','interact','fixture');",
        ).unwrap();
        drop(registry);
        let file = dir.join("registry.db");
        let expected = Registry::summaries(&dir).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "state::tests::interrupted_observation_child",
            ])
            .env("PILSNER_TEST_LINK_ROLLBACK", &file)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(42));
        let reader = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let error = reader
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap_err();
        assert_eq!(
            error.sqlite_error().unwrap().extended_code.get(),
            rusqlite::ffi::SQLITE_READONLY_ROLLBACK
        );
        drop(reader);
        assert_eq!(Registry::summaries(&dir).unwrap(), expected);
        assert_eq!(Registry::destination_ids(&dir).unwrap(), ["srv_fixture"]);
        let (db, version) = read_registry(&dir).unwrap().unwrap();
        assert_eq!(version, REGISTRY_VERSION);
        assert!(db.is_readonly(rusqlite::MAIN_DB).unwrap());
    }

    #[test]
    fn parallel_links_do_not_reserve_a_writer_for_fresh_observations() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("links");
        let registry = Registry::open(&dir).unwrap();
        let db = lock(&registry.db).unwrap();
        db.execute_batch(
            "INSERT INTO hosts (id,relay,key,device_id,scope,secret,observation,observed_at)
             VALUES ('srv_fixture','ws://127.0.0.1:1/ws',zeroblob(32),'dev_fixture','interact','fixture',1,1000);
             BEGIN IMMEDIATE;",
        ).unwrap();
        let other = Registry::open(&dir).unwrap();
        let observer = Observation {
            db: other.db,
            id: "srv_fixture".into(),
            device_id: "dev_fixture".into(),
        };
        observer.ensure_enabled().unwrap();
        observer
            .record_at(Reachability::RecentlyReachable, 1010)
            .unwrap();
        db.execute_batch("ROLLBACK").unwrap();
        let latest = || {
            db.query_row("SELECT observation, observed_at FROM hosts", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
            .unwrap()
        };
        assert_eq!(latest(), (1, 1000));
        observer
            .record_at(Reachability::RecentAttemptFailed, 1020)
            .unwrap();
        assert_eq!(latest(), (2, 1020));
        observer
            .record_at(Reachability::RecentlyReachable, 1030)
            .unwrap();
        assert_eq!(latest(), (1, 1030));
        let refresh = 1030 + OBSERVATION_REFRESH_MS;
        observer
            .record_at(Reachability::RecentlyReachable, refresh)
            .unwrap();
        assert_eq!(latest(), (1, refresh));
        db.execute_batch("UPDATE hosts SET enabled=0").unwrap();
        assert!(observer.ensure_enabled().is_err());
    }

    #[test]
    #[ignore = "spawned by registration_lock_survives_process_exit"]
    fn registration_lock_child() {
        use std::io::Write;
        let dir = std::env::var_os("PILSNER_TEST_HOST_REGISTRY").unwrap();
        let _lock = registration_lock(Path::new(&dir)).unwrap();
        let mut out = std::io::stdout().lock();
        writeln!(out, "REGISTRATION_LOCK_READY").unwrap();
        out.flush().unwrap();
        drop(out);
        loop {
            std::thread::park();
        }
    }

    #[tokio::test]
    async fn registration_lock_survives_process_exit() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("registry");
        let _registry = Registry::open(&dir).unwrap();
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "state::tests::registration_lock_child",
                "--nocapture",
            ])
            .env("PILSNER_TEST_HOST_REGISTRY", &dir)
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut lines = stdout.lines();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(line) = lines.next_line().await.unwrap() {
                if line == "REGISTRATION_LOCK_READY" {
                    return;
                }
            }
            panic!("child exited before acquiring registration lock")
        })
        .await
        .unwrap();
        let competing = registration_lock(&dir).unwrap_err();
        assert!(
            competing
                .to_string()
                .contains("another host registration is in progress")
        );
        child.kill().await.unwrap();
        assert!(dir.join("registry-registration.lock").is_file());
        assert!(registration_lock(&dir).is_ok());
    }

    #[test]
    fn directory_reads_legacy_registry_without_writing_or_fetching_connection_details() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("registry");
        assert!(Registry::destinations(&directory).unwrap().is_empty());
        assert!(Registry::list(&directory).unwrap().is_empty());
        assert!(
            Registry::inspect(&directory, "srv_fixture")
                .unwrap()
                .is_none()
        );
        assert!(!directory.exists());

        let db = database(&directory, "registry.db").unwrap();
        db.execute_batch(
            "CREATE TABLE hosts (id TEXT PRIMARY KEY, relay TEXT NOT NULL, key BLOB NOT NULL,
                 device_id TEXT NOT NULL, scope TEXT NOT NULL, secret TEXT NOT NULL);
             INSERT INTO hosts VALUES ('srv_fixture','ws://127.0.0.1:1/ws',zeroblob(32),
                 'dev_fixture','observe','synthetic secret');
             PRAGMA user_version=1;",
        )
        .unwrap();
        let file = directory.join("registry.db");
        let before = fs::read(&file).unwrap();
        assert_eq!(
            Registry::destinations(&directory).unwrap(),
            [Destination {
                id: "srv_fixture".into(),
                label: None,
                status: None,
            }]
        );
        let legacy = Registry::list(&directory).unwrap();
        assert_eq!(legacy[0].id, "srv_fixture");
        let details = Registry::inspect(&directory, "srv_fixture")
            .unwrap()
            .unwrap();
        assert_eq!(details.registration, legacy[0]);
        assert!(details.metadata.is_empty());
        assert_eq!(fs::read(&file).unwrap(), before);

        let registry = Registry::open(&directory).unwrap();
        assert_eq!(registry.hosts().unwrap(), legacy);
        assert!(registry.set_label("srv_fixture", Some("Build")).unwrap());
        assert_eq!(
            Registry::destinations(&directory).unwrap()[0]
                .label
                .as_deref(),
            Some("Build")
        );
    }

    #[test]
    fn fresh_registry_matches_legacy_catalog_and_refuses_unknown_versions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let fresh_dir = root.path().join("fresh");
        let previous_dir = root.path().join("old");
        let fresh = Registry::open(&fresh_dir)?;
        let old = database(&previous_dir, "registry.db")?;
        old.execute_batch(
            "CREATE TABLE hosts (id TEXT PRIMARY KEY, relay TEXT NOT NULL, key BLOB NOT NULL,
                     device_id TEXT NOT NULL, scope TEXT NOT NULL, secret TEXT NOT NULL);
             INSERT INTO hosts VALUES ('srv_fixture','ws://127.0.0.1:1/ws',zeroblob(32),
                 'dev_fixture','interact','synthetic');
             PRAGMA user_version=1;",
        )?;
        drop(old);
        let catalog = |db: &Connection| -> Result<Vec<(String, String, Option<String>)>> {
            let mut query =
                db.prepare("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name")?;
            Ok(query
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let baseline = catalog(&*lock(&fresh.db)?)?;
        for _ in 0..2 {
            let registry = Registry::open(&previous_dir)?;
            assert_eq!(registry.hosts()?[0].id, "srv_fixture");
            let db = lock(&registry.db)?;
            assert_eq!(catalog(&db)?, baseline);
            let actual: (String, String, String, bool) = db.query_row(
                "SELECT device_id,scope,metadata,enabled FROM hosts",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            assert_eq!(
                actual,
                ("dev_fixture".into(), "interact".into(), "{}".into(), true)
            );
            assert!(db.execute("UPDATE hosts SET enabled=2", []).is_err());
        }
        for version in [0, REGISTRY_VERSION + 1] {
            let db = database(&previous_dir, "registry.db")?;
            db.pragma_update(None, "user_version", version)?;
            drop(db);
            let file = previous_dir.join("registry.db");
            let before = fs::read(&file)?;
            assert!(Registry::open(&previous_dir).is_err());
            assert_eq!(fs::read(file)?, before);
        }
        Ok(())
    }

    #[test]
    fn v2_metadata_upgrade_and_concurrent_updates_preserve_grant_and_pin() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("links");
        let db = database(&dir, "registry.db").unwrap();
        db.execute_batch(
            "CREATE TABLE hosts(id TEXT PRIMARY KEY, relay TEXT NOT NULL, key BLOB NOT NULL,
                 device_id TEXT NOT NULL, scope TEXT NOT NULL, secret TEXT NOT NULL,
                 label TEXT, observation INTEGER, observed_at INTEGER);
             INSERT INTO hosts VALUES ('srv_fixture','ws://127.0.0.1:1/ws',zeroblob(32),
                 'dev_fixture','observe','fixture-only','Original',1,1234);
             PRAGMA user_version=2;",
        )
        .unwrap();
        let before = fs::read(dir.join("registry.db")).unwrap();
        let legacy = Registry::inspect(&dir, "srv_fixture").unwrap().unwrap();
        assert_eq!(legacy.registration.label.as_deref(), Some("Original"));
        assert!(legacy.metadata.is_empty());
        assert_eq!(fs::read(dir.join("registry.db")).unwrap(), before);
        drop(db);

        let a = Registry::open(&dir).unwrap();
        let b = Registry::open(&dir).unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let patch = MetadataPatch::parse(&["region=test".into()], &[]).unwrap();
                barrier.wait();
                a.update("srv_fixture", Some(Some("Build")), patch)
                    .unwrap()
                    .unwrap();
            });
            scope.spawn(|| {
                let patch = MetadataPatch::parse(&["team=tools".into()], &[]).unwrap();
                barrier.wait();
                b.update("srv_fixture", None, patch).unwrap().unwrap();
            });
        });
        drop(a);
        drop(b);
        let merged = Registry::inspect(&dir, "srv_fixture").unwrap().unwrap();
        assert_eq!(
            merged.metadata,
            [
                ("region".into(), "test".into()),
                ("team".into(), "tools".into())
            ]
            .into()
        );
        assert_eq!(merged.registration.label.as_deref(), Some("Build"));
        let mut expected = legacy;
        expected.registration.label = Some("Build".into());
        assert_eq!(merged.registration, expected.registration);

        // After reading the current values, the patch itself can still exceed
        // the persisted bound. The updated label must not be saved on failure.
        let assignments: Vec<_> = (0..17)
            .map(|i| format!("key{i}={}", "x".repeat(4096)))
            .collect();
        let too_large = MetadataPatch::parse(&assignments, &[]).unwrap();
        let registry = Registry::open(&dir).unwrap();
        assert!(
            registry
                .update("srv_fixture", Some(None), too_large)
                .is_err()
        );
        assert_eq!(
            Registry::inspect(&dir, "srv_fixture").unwrap().unwrap(),
            merged
        );

        let db = database(&dir, "registry.db").unwrap();
        let bound: bool = db.query_row(
            "SELECT key=zeroblob(32) AND secret='fixture-only' AND observation=1 AND observed_at=1234
             FROM hosts WHERE id='srv_fixture'",
            [],
            |row| row.get(0),
        ).unwrap();
        assert!(bound);
        // A malformed record cannot be overwritten as if it had empty metadata.
        db.execute("UPDATE hosts SET metadata='[]' WHERE id='srv_fixture'", [])
            .unwrap();
        assert!(Registry::inspect(&dir, "srv_fixture").is_err());
        assert!(
            registry
                .update("srv_fixture", Some(None), MetadataPatch::default())
                .is_err()
        );
        assert_eq!(
            Registry::list(&dir).unwrap()[0].label.as_deref(),
            Some("Build")
        );
    }

    #[tokio::test]
    async fn v3_disabled_registration_does_not_dial_and_survives_reopen() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("links");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = format!("ws://{}/ws", listener.local_addr().unwrap());
        let db = database(&dir, "registry.db").unwrap();
        db.execute_batch(
            "CREATE TABLE hosts (id TEXT PRIMARY KEY, relay TEXT NOT NULL, key BLOB NOT NULL,
                 device_id TEXT NOT NULL, scope TEXT NOT NULL, secret TEXT NOT NULL,
                 label TEXT, observation INTEGER, observed_at INTEGER, metadata TEXT NOT NULL);
             PRAGMA user_version=3;",
        )
        .unwrap();
        db.execute(
            r#"INSERT INTO hosts VALUES ('srv_fixture',?1,zeroblob(32),'dev_fixture','observe',
                 'fixture-only','Build',1,1234,'{"region":"test"}')"#,
            [&relay],
        )
        .unwrap();
        drop(db);
        let before = fs::read(dir.join("registry.db")).unwrap();
        let enabled = Registry::inspect(&dir, "srv_fixture").unwrap().unwrap();
        assert!(enabled.registration.enabled);
        assert_eq!(Registry::destination_ids(&dir).unwrap(), ["srv_fixture"]);
        assert_eq!(fs::read(dir.join("registry.db")).unwrap(), before);

        let registry = Registry::open(&dir).unwrap();
        let mut expected = enabled.clone();
        expected.registration.enabled = false;
        assert_eq!(
            registry.set_enabled("srv_fixture", false).unwrap(),
            Some(expected.clone())
        );
        assert_eq!(
            Registry::list(&dir).unwrap(),
            [expected.registration.clone()]
        );
        assert_eq!(
            Registry::destinations(&dir).unwrap()[0].status,
            Some(Reachability::Disabled)
        );
        assert!(Registry::destination_ids(&dir).unwrap().is_empty());
        drop(registry);

        let reopened = Registry::open(&dir).unwrap();
        assert_eq!(
            Registry::inspect(&dir, "srv_fixture").unwrap(),
            Some(expected)
        );
        for target in ["srv_fixture", "Build"] {
            let rejected = tokio::select! {
                attempt = reopened.connect(target) => attempt.err().unwrap(),
                _ = listener.accept() => panic!("disabled host made a connection"),
            };
            assert!(rejected.to_string().contains(if target == "srv_fixture" {
                "registered host is disabled"
            } else {
                "unknown registered host"
            }));
        }
        // Also ensure a dial did not queue a TCP connection and return an error.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        assert_eq!(
            reopened.set_enabled("srv_fixture", true).unwrap(),
            Some(enabled.clone())
        );
        assert_eq!(
            reopened.set_enabled("srv_fixture", true).unwrap(),
            Some(enabled.clone())
        );
        assert_eq!(Registry::destination_ids(&dir).unwrap(), ["srv_fixture"]);
        assert_eq!(
            reopened.remove_registration("srv_fixture").unwrap(),
            Some(enabled)
        );
        assert!(Registry::inspect(&dir, "srv_fixture").unwrap().is_none());
    }

    #[test]
    fn observation_ages_out_and_future_observations_remain_unknown() {
        let now = 200_000;
        for (status, expected) in [
            (1, Reachability::RecentlyReachable),
            (2, Reachability::RecentAttemptFailed),
        ] {
            assert_eq!(
                Reachability::recent(Some(status), Some(now - OBSERVATION_TTL_MS + 1), now),
                Some(expected)
            );
            assert_eq!(
                Reachability::recent(Some(status), Some(now - OBSERVATION_TTL_MS), now),
                None
            );
            assert_eq!(Reachability::recent(Some(status), Some(now + 1), now), None);
        }
        assert_eq!(Reachability::recent(None, Some(now), now), None);
    }
}
