//! WAL maintenance for the single SQLite writer.
use super::*;
use crate::checkpoint_diagnostics::CheckpointDiagnostics;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::Instant,
};

const CHECKPOINT_CHANGES: u64 = 256;
const WAL_RETAINED_BYTES: u64 = 8 * 1024 * 1024;
const WAL_HIGH_WATER_BYTES: u64 = 16 * 1024 * 1024;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
const TRIM_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const PRESSURE_PAUSE: Duration = Duration::from_millis(25);

#[derive(Clone)]
pub(super) struct CheckpointWake {
    pressure: Arc<AtomicBool>,
    wake: SyncSender<()>,
}

pub(super) struct BackgroundCheckpoint {
    stop: Arc<AtomicBool>,
    work: CheckpointWake,
    thread: Option<thread::JoinHandle<()>>,
}

impl BackgroundCheckpoint {
    pub(super) fn start(
        path: &Path,
        server_id: &str,
        diagnostics: Option<Arc<CheckpointDiagnostics>>,
    ) -> Result<Self> {
        let connection = pilsner_storage::WalCheckpoint::open(path, server_id)?;
        let (wake, pending) = sync_channel(1);
        let pressure = Arc::new(AtomicBool::new(false));
        let under_pressure = pressure.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = thread::Builder::new()
            .name("pilsner-checkpoint".to_owned())
            .spawn(move || {
                while !stopping.load(Ordering::Acquire) {
                    if under_pressure.load(Ordering::Acquire) {
                        // The writer owns the trim attempt. Do not busy-spin
                        // while it holds the pressure flag or retries later.
                        thread::sleep(PRESSURE_PAUSE);
                        continue;
                    }
                    if pending.recv().is_err() {
                        break;
                    }
                    if let Some(diagnostics) = &diagnostics {
                        let start = Instant::now();
                        let outcome = connection.passive_outcome();
                        diagnostics.passive(outcome, start.elapsed());
                    } else if connection.passive().is_err() {
                        tracing::debug!("background SQLite checkpoint did not complete");
                    }
                }
            })?;
        Ok(Self {
            stop,
            work: CheckpointWake { pressure, wake },
            thread: Some(thread),
        })
    }

    pub(super) fn notification(&self) -> CheckpointWake {
        self.work.clone()
    }

    pub(super) fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.store(true, Ordering::Release);
            let _ = self.work.wake.try_send(());
            if thread.join().is_err() {
                tracing::warn!("background SQLite checkpoint thread stopped unexpectedly");
            }
        }
    }
}

impl Drop for BackgroundCheckpoint {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) struct CheckpointSchedule {
    wal: PathBuf,
    wake: Option<CheckpointWake>,
    last_change: u64,
    last_wake: u64,
    next_sample: Instant,
    next_trim: Instant,
    diagnostics: Option<Arc<CheckpointDiagnostics>>,
}

impl CheckpointSchedule {
    pub(super) fn new(
        store: &Store,
        path: &Path,
        wake: Option<CheckpointWake>,
        diagnostics: Option<Arc<CheckpointDiagnostics>>,
    ) -> Result<Self> {
        store.limit_reusable_wal(WAL_RETAINED_BYTES)?;
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        let now = Instant::now();
        let changes = store.total_changes();
        Ok(Self {
            wal: wal.into(),
            wake,
            last_change: changes,
            last_wake: changes,
            next_sample: now,
            next_trim: now,
            diagnostics,
        })
    }

    pub(super) fn after_work(&mut self, store: &Store) {
        let current = store.total_changes();
        if current == self.last_change {
            return;
        }
        self.last_change = current;
        let now = Instant::now();
        let passive_due = current.saturating_sub(self.last_wake) >= CHECKPOINT_CHANGES;
        if !passive_due && now < self.next_sample {
            return;
        }
        self.next_sample = now + SAMPLE_INTERVAL;
        if passive_due {
            self.last_wake = current;
        }
        self.sample(store, now, passive_due);
    }

    pub(super) fn at_start(&mut self, store: &Store) {
        self.sample(store, Instant::now(), false);
    }

    fn sample(&mut self, store: &Store, now: Instant, passive_due: bool) {
        let bytes = match fs::symlink_metadata(&self.wal) {
            Ok(metadata) if metadata.is_file() => metadata.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            _ => {
                tracing::debug!("could not sample SQLite WAL size");
                return;
            }
        };
        let high = bytes >= WAL_HIGH_WATER_BYTES;
        if let Some(wake) = &self.wake {
            wake.pressure.store(high, Ordering::Release);
            if !high && passive_due {
                let _ = wake.wake.try_send(());
            }
        }
        // The actor admits no more work during this attempt. Suspending passive
        // work also avoids competing for SQLite's checkpoint lock on retries.
        if high && now >= self.next_trim {
            let started = self.diagnostics.as_ref().map(|_| Instant::now());
            let outcome = store.trim_wal();
            if let (Some(diagnostics), Some(started)) = (&self.diagnostics, started) {
                diagnostics.trim(&outcome, started.elapsed());
            }
            match outcome {
                Ok(true) => {
                    if let Some(wake) = &self.wake {
                        wake.pressure.store(false, Ordering::Release);
                    }
                    tracing::debug!(bytes, "reclaimed host SQLite WAL");
                }
                Ok(false) => tracing::debug!(bytes, "host SQLite WAL still in use"),
                Err(error) => tracing::debug!(bytes, %error, "could not reclaim host SQLite WAL"),
            }
            self.next_trim = Instant::now() + TRIM_RETRY_INTERVAL;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_disconnects_wakes_before_the_writer_closes() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("host.db");
        let mut store = Store::open(&path)?;
        let project = store.register("/checkpoint-fixture", "Fixture", false)?;
        let id = store.server_id()?;
        let mut background = BackgroundCheckpoint::start(&path, &id, None)?;
        let wake = background.notification();
        let _ = wake.wake.try_send(());

        background.stop();
        assert!(matches!(
            wake.wake.try_send(()),
            Err(std::sync::mpsc::TrySendError::Disconnected(()))
        ));
        store.checkpoint()?;
        drop(store);
        let reopened = Store::open(&path)?;
        assert_eq!(reopened.server_id()?, id);
        assert_eq!(reopened.projects()?, [project]);
        Ok(())
    }
}
