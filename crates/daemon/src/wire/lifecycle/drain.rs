//! Keep a worker generation stable while checking and committing an explicit drain.
use super::{Host, Principal, RESTART, SHUTDOWN, owner};
use anyhow::{Context, Result, ensure};
use pilsner_terminal::{TerminalClient, WorkerDescriptor};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::ErrorKind,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};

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

struct Publication {
    dir: File,
    root: PathBuf,
}

impl Publication {
    fn reserve(root: PathBuf) -> Result<Self> {
        let dir = File::open(&root)?;
        dir.try_lock()?;
        Ok(Self { dir, root })
    }

    fn inspect(&self) -> Result<Option<WorkerDescriptor>> {
        let held = self.dir.metadata()?;
        let named = self.root.symlink_metadata()?;
        ensure!(named.is_dir() && held.dev() == named.dev() && held.ino() == named.ino());
        let worker = match WorkerDescriptor::read(&self.root.join("worker.json")) {
            Ok(worker) => Some(worker),
            Err(pilsner_terminal::TerminalError::Io(e)) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let mut socket = false;
        let mut marker = false;
        // A replaced worker may continue to own an earlier shell. Never
        // infer an empty roster solely from a missing descriptor.
        for (index, row) in fs::read_dir(&self.root)?.enumerate() {
            ensure!(index < 512);
            let row = row?;
            if !row.file_name().as_encoded_bytes().starts_with(b"p-") {
                continue;
            }
            let endpoint = Path::new(&worker.as_ref().context("unregistered worker")?.endpoint);
            let meta = row.path().symlink_metadata()?;
            ensure!(meta.uid() == held.uid() && meta.mode() & 0o077 == 0);
            if row.path() == endpoint && meta.file_type().is_socket() {
                socket = true;
            } else {
                ensure!(
                    row.path() == endpoint.with_extension("live")
                        && meta.is_file()
                        && meta.nlink() == 1
                );
                marker = true;
            }
        }
        ensure!(socket == worker.is_some() && marker == worker.is_some());
        Ok(worker)
    }
}

pub(super) enum Failure {
    Unavailable,
    Unconfirmed,
}

pub(super) struct Guard<'a> {
    _admission: tokio::sync::RwLockWriteGuard<'a, ()>,
    _registration: Publication,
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
    let (registration, descriptor) = tokio::task::spawn_blocking(move || -> Result<_> {
        let registration = Publication::reserve(runtime)?;
        let worker = registration.inspect()?;
        Ok((registration, worker))
    })
    .await
    .map_err(|_| Unavailable)?
    .map_err(|_| Unavailable)?;
    let guard = Guard {
        _admission: admission,
        _registration: registration,
    };
    let Some(descriptor) = descriptor else {
        return Ok(guard);
    };
    let prepared = async {
        let client = TerminalClient::connect(descriptor).await?;
        let drain = client.prepare_drain().await?;
        ensure!(super::scope::allowed(h, actor, &drain).await);
        let record = h.home.join("runtime/worker.json");
        ensure!(guard._registration.inspect()?.is_some() && client.matches_registration(&record));
        Ok::<_, anyhow::Error>(drain)
    };
    let drain = timeout(Duration::from_secs(7), prepared)
        .await
        .map_err(|_| Unavailable)?
        .map_err(|_| Unavailable)?;
    if !allowed() {
        return Err(Unavailable);
    }
    let scripts = drain.scripts.clone();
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
    Ok(guard)
}
