use crate::{
    LinkClient, RelayEndpoint, Scope,
    protocol::{Invitation, check_name, new_secret, valid_id, valid_secret},
};
use anyhow::{Context, Result, ensure};
use pilsner_relay::protected;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const MAX_LABELS: i64 = 1024;
const MAX_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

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
    db: Mutex<Connection>,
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
    ) -> Result<(String, String, Scope)> {
        check_name(name)?;
        ensure!(valid_secret(secret), "invalid or expired invitation");
        let now = now()?;
        let mut db = lock(&self.state.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope: String = tx
            .query_row(
                "DELETE FROM invites WHERE digest=?1 AND expires>?2 AND relay=?3 RETURNING scope",
                params![digest(secret).as_slice(), now, endpoint.to_string()],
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
}

impl Registry {
    /// Discover paired destinations without selecting credentials, creating a
    /// registry, or dialing any host. Reachability is not tracked here.
    pub fn destination_ids(private_dir: &Path) -> Result<Vec<String>> {
        let metadata = match fs::symlink_metadata(private_dir) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        private_directory(&metadata)?;
        let path = private_dir.join("registry.db");
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        private_database(&metadata)?;
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.pragma_update(None, "trusted_schema", false)?;
        let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(version == 1, "unsupported host registry schema");
        let mut query = db.prepare("SELECT id FROM hosts ORDER BY id")?;
        let mut rows = query.query([])?;
        let mut hosts = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            valid_id(&id)?;
            hosts.push(id);
            ensure!(
                hosts.len() <= MAX_LABELS as usize,
                "host registry limit exceeded"
            );
        }
        Ok(hosts)
    }

    pub fn open(private_dir: &Path) -> Result<Self> {
        let mut db = database(private_dir, "registry.db")?;
        initialize(
            &mut db,
            "CREATE TABLE hosts (id TEXT PRIMARY KEY, relay TEXT NOT NULL, key BLOB NOT NULL,
                 device_id TEXT NOT NULL, scope TEXT NOT NULL, secret TEXT NOT NULL);",
        )?;
        Ok(Self { db: Mutex::new(db) })
    }

    pub fn hosts(&self) -> Result<Vec<RegisteredHost>> {
        let db = lock(&self.db)?;
        let mut q = db.prepare("SELECT id,relay,device_id,scope FROM hosts ORDER BY id")?;
        let mut rows = q.query([])?;
        let mut hosts = Vec::new();
        while let Some(row) = rows.next()? {
            hosts.push(host_info(row)?);
        }
        Ok(hosts)
    }

    pub fn remove(&self, id: &str) -> Result<bool> {
        valid_id(id)?;
        let db = lock(&self.db)?;
        Ok(db.execute("DELETE FROM hosts WHERE id=?1", [id])? != 0)
    }

    pub async fn pair(&self, token: &str, device_name: &str) -> Result<RegisteredHost> {
        check_name(device_name)?;
        let invite = Invitation::decode(token)?;
        ensure!(invite.expires > now()?, "invitation has expired");
        {
            let db = lock(&self.db)?;
            check_pin(&db, &invite)?;
        }
        let saved = LinkClient::redeem(&invite, device_name).await?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_pin(&tx, &invite)?;
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM hosts WHERE id!=?1",
            [&saved.info.id],
            |r| r.get(0),
        )?;
        ensure!(count < MAX_LABELS, "host registry limit reached");
        tx.execute("INSERT INTO hosts(id,relay,key,device_id,scope,secret) VALUES (?1,?2,?3,?4,?5,?6)
                    ON CONFLICT(id) DO UPDATE SET relay=excluded.relay, device_id=excluded.device_id,
                      scope=excluded.scope,secret=excluded.secret",
            params![saved.info.id,saved.info.relay.to_string(),saved.key.as_slice(),saved.info.device_id,
                saved.info.scope.name(),saved.secret])?;
        tx.commit()?;
        Ok(saved.info)
    }

    pub async fn connect(&self, id: &str) -> Result<LinkClient> {
        valid_id(id)?;
        let saved = {
            let db = lock(&self.db)?;
            let mut query =
                db.prepare("SELECT id,relay,device_id,scope,key,secret FROM hosts WHERE id=?1")?;
            let mut rows = query.query([id])?;
            let row = rows.next()?.context("unknown registered host")?;
            SavedHost {
                info: host_info(row)?,
                key: row
                    .get::<_, Vec<u8>>(4)?
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid stored host key"))?,
                secret: row.get(5)?,
            }
        };
        LinkClient::authenticate(saved).await
    }
}

fn host_info(row: &rusqlite::Row<'_>) -> Result<RegisteredHost> {
    Ok(RegisteredHost {
        id: row.get(0)?,
        relay: RelayEndpoint::parse(&row.get::<_, String>(1)?)?,
        device_id: row.get(2)?,
        scope: Scope::from_name(&row.get::<_, String>(3)?)?,
    })
}

fn check_pin(db: &Connection, invite: &Invitation) -> Result<()> {
    let old: Option<Vec<u8>> = db
        .query_row(
            "SELECT key FROM hosts WHERE id=?1",
            [&invite.host_id],
            |r| r.get(0),
        )
        .optional()?;
    ensure!(
        old.is_none_or(|key| key == invite.key),
        "host key changed; remove and verify the existing host before replacing its pin"
    );
    Ok(())
}
