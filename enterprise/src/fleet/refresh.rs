use super::{MachineClient, Reconciliation};
use crate::{http::utc_seconds, store::Store};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{File, OpenOptions},
    future::Future,
    path::Path,
    sync::Arc,
    time::Duration,
};

/// Hold the file lock until the CLI refresh exits, including any local commit.
pub struct RefreshLock {
    _file: File,
}

impl RefreshLock {
    pub fn acquire(database: &Path) -> Result<Self> {
        let database = database.canonicalize()?;
        let mut name = database
            .file_name()
            .context("invalid database path")?
            .to_owned();
        name.push(".fleet-refresh.lock");
        let path = database.with_file_name(name);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        file.try_lock()
            .context("could not acquire exclusive fleet refresh lock")?;
        Ok(Self { _file: file })
    }
}

#[derive(Clone, Copy)]
pub struct RefreshSchedule {
    interval: u64,
    retry_max: u64,
}

pub struct RefreshEvent {
    pub outcome: Result<Reconciliation>,
    pub next_attempt: Duration,
}

impl RefreshSchedule {
    pub fn new(interval: u64, retry_max: u64) -> Result<Self> {
        ensure!(
            (2..=3600).contains(&interval),
            "refresh interval must be 2 to 3600 seconds"
        );
        ensure!(
            (1..=interval).contains(&retry_max),
            "retry maximum must be 1 second to the refresh interval"
        );
        Ok(Self {
            interval,
            retry_max,
        })
    }

    pub async fn run(
        self,
        client: &MachineClient,
        store: Arc<Store>,
        shutdown: impl Future<Output = ()>,
        mut observe: impl FnMut(RefreshEvent) -> Result<()>,
    ) -> Result<()> {
        tokio::pin!(shutdown);
        let mut retry = 1;
        loop {
            let bundle = tokio::select! {
                biased;
                _ = &mut shutdown => return Ok(()),
                result = client.fetch(utc_seconds()) => result,
            };
            let outcome = match bundle {
                Ok(bundle) => {
                    let store = store.clone();
                    let org = client.org.clone();
                    let machine = client.machine.clone();
                    // Finish any transaction already started before releasing the exclusive lock.
                    tokio::task::spawn_blocking(move || {
                        store.reconcile_machine_policy(&org, &machine, &bundle, utc_seconds())
                    })
                    .await
                    .context("policy reconciliation task failed")?
                    .map_err(Into::into)
                }
                Err(err) => Err(err),
            };
            let delay = match &outcome {
                Ok(result) if let Some(expiry) = result.policy_expires_at => {
                    retry = 1;
                    self.interval
                        .min((expiry.saturating_sub(utc_seconds()) / 2).max(1) as u64)
                }
                _ => {
                    let delay = retry;
                    retry = (retry * 2).min(self.retry_max);
                    delay
                }
            };
            let next_attempt = Duration::from_secs(delay);
            observe(RefreshEvent {
                outcome,
                next_attempt,
            })?;
            tokio::select! {
                biased;
                _ = &mut shutdown => return Ok(()),
                _ = tokio::time::sleep(next_attempt) => {}
            }
        }
    }
}
