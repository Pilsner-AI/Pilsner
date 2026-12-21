//! Keep a worker generation stable while checking and committing an explicit drain.
use super::{Host, Principal, RESTART, SHUTDOWN, owner};
use crate::config_home::{DrainReceipt, Home, Runtime};
use anyhow::{Context, Result, ensure};
use pilsner_terminal::{TerminalClient, WorkerDescriptor};
use rustix::{
    fs::{self, AtFlags, Dir, FileType, Mode, OFlags, Stat},
    io::Errno,
};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::time::{Instant, sleep, timeout, timeout_at};

const RECORD: &str = "worker.json";
const RECEIPT: &str = "terminal-drain.json";
const RECORD_LIMIT: u64 = 16 * 1024;
// Start before prepare is sent. The worker gives the reservation 10 seconds,
// including the time it spends sending back the roster.
const SUBMIT_BUDGET: Duration = Duration::from_secs(9);
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
const DIRECTORY: OFlags = READ.union(OFlags::DIRECTORY);

pub(super) fn authorized(h: &Host, actor: &Principal, local: bool, restart: bool) -> bool {
    let policy = h.policy.as_ref();
    owner(h, actor, local)
        && actor.check(policy, "terminal.list", &Value::Null).is_ok()
        && if restart {
            actor.check(policy, "daemon.restart", &Value::Null).is_ok()
                && actor
                    .check(policy, RESTART, &json!({"killTerminals":true}))
                    .is_ok()
        } else {
            actor
                .check(policy, SHUTDOWN, &json!({"keepTerminals":false}))
                .is_ok()
        }
}

fn open_directory(path: &Path) -> Result<File> {
    ensure!(path.is_absolute());
    let mut dir = fs::open("/", DIRECTORY, Mode::empty())?;
    for part in path.components() {
        match part {
            Component::RootDir => (),
            Component::Normal(part) => dir = fs::openat(&dir, part, DIRECTORY, Mode::empty())?,
            _ => anyhow::bail!("invalid runtime path"),
        }
    }
    Ok(File::from(dir))
}

fn same_inode(a: &Stat, b: &Stat) -> bool {
    a.st_dev == b.st_dev && a.st_ino == b.st_ino
}

fn same_entry(a: &Stat, b: &Stat) -> bool {
    same_inode(a, b)
        && a.st_mode == b.st_mode
        && a.st_uid == b.st_uid
        && a.st_gid == b.st_gid
        && a.st_nlink == b.st_nlink
        && a.st_size == b.st_size
        && a.st_ctime == b.st_ctime
        && a.st_ctime_nsec == b.st_ctime_nsec
}

struct WorkerRegistration {
    descriptor: WorkerDescriptor,
    contents: Vec<u8>,
    record: Stat,
    socket: Stat,
    marker: Stat,
}

impl WorkerRegistration {
    fn matches(&self, current: &Self) -> bool {
        same_entry(&self.record, &current.record)
            && same_entry(&self.socket, &current.socket)
            && same_entry(&self.marker, &current.marker)
            && bool::from(self.contents.ct_eq(&current.contents))
    }
}

struct Publication {
    dir: File,
    root: PathBuf,
}

impl Publication {
    fn reserve(root: PathBuf) -> Result<Self> {
        let dir = open_directory(&root)?;
        dir.try_lock()?;
        Ok(Self { dir, root })
    }

    fn verify_directory(&self) -> Result<Stat> {
        let held = fs::fstat(&self.dir)?;
        let named = fs::fstat(open_directory(&self.root)?)?;
        ensure!(held.st_mode & 0o077 == 0 && same_inode(&held, &named));
        Ok(held)
    }

    fn entry(&self, name: &str) -> Result<Option<Stat>> {
        match fs::statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(entry) => Ok(Some(entry)),
            Err(Errno::NOENT) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn inspect(&self) -> Result<Option<WorkerRegistration>> {
        let held = self.verify_directory()?;
        let record = match fs::openat(&self.dir, RECORD, READ, Mode::empty()) {
            Ok(fd) => {
                let before = fs::fstat(&fd)?;
                ensure!(
                    FileType::from_raw_mode(before.st_mode) == FileType::RegularFile
                        && before.st_uid == held.st_uid
                        && before.st_mode & 0o077 == 0
                        && before.st_nlink == 1
                );
                let mut contents = Vec::new();
                File::from(fd)
                    .take(RECORD_LIMIT + 1)
                    .read_to_end(&mut contents)?;
                ensure!(contents.len() as u64 <= RECORD_LIMIT);
                ensure!(
                    self.entry(RECORD)?
                        .is_some_and(|named| same_entry(&before, &named))
                );
                Some((
                    serde_json::from_slice::<WorkerDescriptor>(&contents)?,
                    contents,
                    before,
                ))
            }
            Err(Errno::NOENT) => None,
            Err(error) => return Err(error.into()),
        };

        let mut socket = None;
        let mut marker = None;
        // A replaced worker may continue to own an earlier shell. Never
        // infer an empty roster solely from a missing descriptor.
        for (index, row) in Dir::read_from(&self.dir)?.enumerate() {
            ensure!(index < 512);
            let row = row?;
            let name = row.file_name();
            if !name.to_bytes().starts_with(b"p-") {
                continue;
            }
            let endpoint = Path::new(&record.as_ref().context("unregistered worker")?.0.endpoint);
            let name = name.to_str()?;
            let meta = self.entry(name)?.context("worker entry disappeared")?;
            ensure!(meta.st_uid == held.st_uid && meta.st_mode & 0o077 == 0 && meta.st_nlink == 1);
            if self.root.join(name) == endpoint
                && FileType::from_raw_mode(meta.st_mode) == FileType::Socket
            {
                socket = Some(meta);
            } else {
                ensure!(
                    self.root.join(name) == endpoint.with_extension("live")
                        && FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile
                );
                marker = Some(meta);
            }
        }
        self.verify_directory()?;
        match record {
            None => {
                ensure!(self.entry(RECORD)?.is_none());
                Ok(None)
            }
            Some((descriptor, contents, record)) => {
                ensure!(
                    self.entry(RECORD)?
                        .is_some_and(|named| same_entry(&record, &named))
                );
                Ok(Some(WorkerRegistration {
                    descriptor,
                    contents,
                    record,
                    socket: socket.context("missing worker socket")?,
                    marker: marker.context("missing worker marker")?,
                }))
            }
        }
    }
}

#[derive(Debug)]
pub(super) enum Failure {
    Unavailable,
    Unconfirmed,
}

pub(super) struct Guard<'a> {
    _admission: tokio::sync::RwLockWriteGuard<'a, ()>,
    _registration: Arc<Publication>,
}

/// Owns cleanup for a new receipt until we may have written a commit frame.
struct Receipt {
    publication: Arc<Publication>,
    storage: Arc<Runtime>,
    worker: DrainReceipt,
    entry: Stat,
    fresh: bool,
}

impl Receipt {
    fn begin(
        publication: Arc<Publication>,
        storage: Runtime,
        worker: DrainReceipt,
    ) -> Result<Self, Failure> {
        use Failure::*;
        let prior = storage.pending_drain().map_err(|_| Unconfirmed)?;
        if prior.as_ref().is_some_and(|value| value != &worker) {
            return Err(Unconfirmed);
        }
        let before = publication.entry(RECEIPT).map_err(|_| Unconfirmed)?;
        if before.is_some() != prior.is_some() {
            return Err(Unconfirmed);
        }
        // The publication lock serializes every daemon writer. Saving can
        // fail after rename, so inspect the result even if fsync reports an error.
        let saved = storage.begin_drain(&worker);
        let Some(entry) = publication.entry(RECEIPT).map_err(|_| Unconfirmed)? else {
            return Err(
                if prior.is_none() && matches!(storage.pending_drain(), Ok(None)) {
                    Unavailable
                } else {
                    Unconfirmed
                },
            );
        };
        if before.is_some_and(|before| !same_entry(&before, &entry))
            || !matches!(storage.pending_drain(), Ok(Some(value)) if value == worker)
        {
            return Err(Unconfirmed);
        }
        let receipt = Self {
            publication,
            storage: Arc::new(storage),
            worker,
            entry,
            fresh: prior.is_none(),
        };
        if saved.is_err() {
            return Err(receipt.abandon());
        }
        Ok(receipt)
    }

    fn still_current(&self) -> bool {
        receipt_matches(&self.publication, &self.entry)
    }

    fn abandon(mut self) -> Failure {
        let fresh = std::mem::take(&mut self.fresh);
        if fresh && self.still_current() && self.storage.confirm_drain(&self.worker).is_ok() {
            Failure::Unavailable
        } else {
            Failure::Unconfirmed
        }
    }
}

impl Drop for Receipt {
    fn drop(&mut self) {
        if !std::mem::take(&mut self.fresh) {
            return;
        }
        // Cancellation before submission must not leave a new receipt behind.
        // Keep the publication lock through the asynchronous cleanup.
        let publication = self.publication.clone();
        let storage = self.storage.clone();
        let entry = self.entry;
        let worker = DrainReceipt {
            pid: self.worker.pid,
            generation: self.worker.generation.clone(),
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                if receipt_matches(&publication, &entry) {
                    let _ = storage.confirm_drain(&worker);
                }
            });
        }
    }
}

fn receipt_matches(publication: &Publication, expected: &Stat) -> bool {
    publication
        .entry(RECEIPT)
        .is_ok_and(|entry| entry.is_some_and(|entry| same_entry(expected, &entry)))
}

pub(super) async fn close<'a>(
    h: &'a Host,
    actor: &Principal,
    allowed: impl Fn() -> bool,
) -> Result<Guard<'a>, Failure> {
    use Failure::*;
    let _settings = h.reload_lock.try_lock().map_err(|_| Unavailable)?;
    let _scripts = h.script_ports.try_lock().map_err(|_| Unavailable)?;
    let admission = h.terminal_admission.try_write().map_err(|_| Unavailable)?;
    let runtime = h.home.join("runtime");
    let (registration, worker, storage, prior) =
        tokio::task::spawn_blocking(move || -> Result<_> {
            let registration = Arc::new(Publication::reserve(runtime)?);
            let storage = Home::open(registration.root.parent().context("missing home")?)?
                .context("missing home")?
                .runtime()?
                .context("missing runtime")?;
            let worker = registration.inspect()?;
            let prior = storage.pending_drain()?;
            Ok((registration, worker, storage, prior))
        })
        .await
        .map_err(|_| Unavailable)?
        .map_err(|_| Unavailable)?;
    let guard = Guard {
        _admission: admission,
        _registration: registration.clone(),
    };
    let Some(worker) = worker else {
        return if prior.is_some() {
            Err(Unconfirmed)
        } else {
            Ok(guard)
        };
    };
    let generation = Path::new(&worker.descriptor.endpoint)
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("p-"))
        .filter(|id| id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or(Unavailable)?;
    let receipt = DrainReceipt {
        pid: worker.descriptor.pid,
        generation: generation.to_owned(),
    };
    if prior.as_ref().is_some_and(|previous| previous != &receipt) {
        return Err(Unconfirmed);
    }
    let preflight_failure = || {
        if prior.is_some() {
            Unconfirmed
        } else {
            Unavailable
        }
    };
    let prepared = async {
        let client = TerminalClient::connect(worker.descriptor.clone()).await?;
        let deadline = Instant::now() + SUBMIT_BUDGET;
        let drain = client.prepare_drain().await?;
        ensure!(super::scope::allowed(h, actor, &drain).await && allowed());
        Ok::<_, anyhow::Error>((drain, deadline))
    };
    let (drain, deadline) = timeout(Duration::from_secs(7), prepared)
        .await
        .map_err(|_| preflight_failure())?
        .map_err(|_| preflight_failure())?;

    let publication = registration.clone();
    let mut receipt =
        tokio::task::spawn_blocking(move || Receipt::begin(publication, storage, receipt))
            .await
            .map_err(|_| Unconfirmed)??;
    let scripts = drain.scripts.clone();
    let receipt_entry = receipt.entry;
    let current = Instant::now() < deadline
        && timeout_at(deadline, async {
            if !super::scope::allowed(h, actor, &drain).await {
                return false;
            }
            tokio::task::spawn_blocking(move || {
                registration
                    .inspect()
                    .is_ok_and(|current| current.is_some_and(|current| worker.matches(&current)))
                    && receipt_matches(&registration, &receipt_entry)
            })
            .await
            .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
    if !current || !allowed() || Instant::now() >= deadline {
        drop(drain);
        return Err(tokio::task::spawn_blocking(move || receipt.abandon())
            .await
            .unwrap_or(Unconfirmed));
    }

    // From here on a failed or lost reply might mean the worker acted.
    // Preserve the receipt and never retry the commit automatically.
    receipt.fresh = false;
    timeout(Duration::from_secs(10), drain.commit())
        .await
        .map_err(|_| Unconfirmed)?
        .map_err(|_| Unconfirmed)?;
    for (workspace, runs) in scripts {
        for run in runs {
            if let Some(port) = run.port {
                let target = pilsner_tunnels::ScriptTarget {
                    workspace: workspace.clone(),
                    name: run.name,
                    terminal: run.terminal_id,
                    port,
                };
                h.config
                    .read()
                    .await
                    .tunnels
                    .close_script(&target, None)
                    .await;
            }
        }
    }
    let until = Instant::now() + Duration::from_secs(2);
    while !matches!(guard._registration.inspect(), Ok(None)) {
        if Instant::now() >= until {
            return Err(Unconfirmed);
        }
        sleep(Duration::from_millis(20)).await;
    }
    tokio::task::spawn_blocking(move || {
        ensure!(receipt.still_current());
        receipt.storage.confirm_drain(&receipt.worker)
    })
    .await
    .map_err(|_| Unconfirmed)?
    .map_err(|_| Unconfirmed)?;
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::{
            fs::{PermissionsExt, symlink},
            net::UnixListener,
        },
    };

    fn runtime(home: &Path) -> PathBuf {
        let runtime = home.join("runtime");
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        runtime
    }

    #[test]
    fn identical_record_replacement_does_not_keep_the_reservation() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let home = temporary.path().canonicalize()?;
        let runtime = runtime(&home);
        let publication = Publication::reserve(runtime.clone())?;
        let endpoint = runtime.join("p-0123456789abcdef");
        let _listener = UnixListener::bind(&endpoint)?;
        let marker = endpoint.with_extension("live");
        let descriptor = json!({"version":1, "pid":7, "endpoint":endpoint, "token":"fixture"});
        let bytes = serde_json::to_vec(&descriptor)?;
        let private = |path: &Path, bytes: &[u8]| -> Result<()> {
            fs::write(path, bytes)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(())
        };
        fs::set_permissions(&endpoint, fs::Permissions::from_mode(0o600))?;
        private(&marker, b"")?;
        let record = runtime.join(RECORD);
        private(&record, &bytes)?;
        let original = publication.inspect()?.unwrap();
        assert!(original.matches(&publication.inspect()?.unwrap()));

        let replacement = runtime.join("replacement");
        private(&replacement, &bytes)?;
        fs::rename(replacement, &record)?;
        assert!(!original.matches(&publication.inspect()?.unwrap()));

        let saved = runtime.join("saved");
        fs::rename(&record, &saved)?;
        symlink(&saved, &record)?;
        assert!(publication.inspect().is_err());
        Ok(())
    }

    #[test]
    fn abandoned_reservation_removes_only_its_own_receipt() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let home = temporary.path().canonicalize()?;
        let runtime = runtime(&home);
        let publication = Arc::new(Publication::reserve(runtime.clone())?);
        let storage = || {
            Home::open(&home)
                .unwrap()
                .unwrap()
                .runtime()
                .unwrap()
                .unwrap()
        };
        let worker = || DrainReceipt {
            pid: 7,
            generation: "0123456789abcdef".into(),
        };

        let fresh = Receipt::begin(publication.clone(), storage(), worker()).unwrap();
        assert!(matches!(fresh.abandon(), Failure::Unavailable));
        assert!(storage().pending_drain()?.is_none());

        storage().begin_drain(&worker())?;
        let prior = Receipt::begin(publication.clone(), storage(), worker()).unwrap();
        assert!(matches!(prior.abandon(), Failure::Unconfirmed));
        assert!(
            storage()
                .pending_drain()?
                .is_some_and(|receipt| receipt == worker())
        );

        storage().confirm_drain(&worker())?;
        let fresh = Receipt::begin(publication.clone(), storage(), worker()).unwrap();
        let filename = runtime.join(RECEIPT);
        fs::rename(&filename, runtime.join("old-receipt"))?;
        storage().begin_drain(&worker())?;
        assert!(matches!(fresh.abandon(), Failure::Unconfirmed));
        assert!(
            storage()
                .pending_drain()?
                .is_some_and(|receipt| receipt == worker())
        );
        Ok(())
    }
}
