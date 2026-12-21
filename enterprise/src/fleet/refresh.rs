use super::{MachineClient, Reconciliation};
use crate::{http::utc_seconds, store::Store};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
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
    stagger_percent: u8,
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
            stagger_percent: 20,
        })
    }

    /// Move scheduled attempts up by at most this percentage. Zero keeps the
    /// original cadence, and the initial fetch always starts immediately.
    pub fn with_stagger_percent(mut self, percent: u8) -> Result<Self> {
        ensure!(percent <= 50, "refresh stagger must be 0 to 50 percent");
        self.stagger_percent = percent;
        Ok(self)
    }

    fn delay(self, stagger: Stagger, expiry: Option<i64>, now: i64, retry: &mut u64) -> Duration {
        let (base, seed) = if let Some(expiry) = expiry {
            *retry = 1;
            (
                self.interval
                    .min((expiry.saturating_sub(now) / 2).max(1) as u64),
                stagger.scheduled,
            )
        } else {
            let base = *retry;
            *retry = (*retry * 2).min(self.retry_max);
            (base, stagger.retry)
        };
        let advance_max = base * u64::from(self.stagger_percent) / 100;
        Duration::from_secs(base - seed % (advance_max + 1))
    }

    pub async fn run(
        self,
        client: &MachineClient,
        store: Arc<Store>,
        shutdown: impl Future<Output = ()>,
        mut observe: impl FnMut(RefreshEvent) -> Result<()>,
    ) -> Result<()> {
        tokio::pin!(shutdown);
        let stagger = Stagger::new(&client.org, &client.machine);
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
            let expiry = outcome
                .as_ref()
                .ok()
                .and_then(|result| result.policy_expires_at);
            let next_attempt = self.delay(stagger, expiry, utc_seconds(), &mut retry);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stagger {
    scheduled: u64,
    retry: u64,
}

impl Stagger {
    fn new(org: &str, machine: &str) -> Self {
        // Length framing distinguishes the organization and machine even when
        // either ID contains common separators. Neither input is a credential.
        let mut hash = Sha256::new();
        hash.update(b"pilsner-fleet-refresh-stagger-v1\0");
        hash.update((org.len() as u64).to_be_bytes());
        hash.update(org.as_bytes());
        hash.update(machine.as_bytes());
        let digest = hash.finalize();
        Self {
            scheduled: u64::from_be_bytes(std::array::from_fn(|index| digest[index])),
            retry: u64::from_be_bytes(std::array::from_fn(|index| digest[8 + index])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn deterministic_retries_stay_within_the_cap_and_reset_after_a_valid_lease() {
        let schedule = RefreshSchedule::new(300, 20).unwrap();
        let stagger = Stagger::new("fixture-org", "fixture-machine");
        assert_eq!(stagger, Stagger::new("fixture-org", "fixture-machine"));
        assert_ne!(stagger, Stagger::new("other-org", "fixture-machine"));
        assert_ne!(stagger, Stagger::new("fixture-org", "other-machine"));
        assert_ne!(Stagger::new("a-b", "c"), Stagger::new("a", "b-c"));

        let run = |stagger| {
            let mut retry = 1;
            [1, 2, 4, 8, 16, 20, 20].map(|base| {
                let seconds = schedule.delay(stagger, None, 100, &mut retry).as_secs();
                assert!((base - base / 5..=base).contains(&seconds));
                seconds
            })
        };
        let delays = run(stagger);
        assert_eq!(delays, run(Stagger::new("fixture-org", "fixture-machine")));
        assert_eq!(delays[..3], [1, 2, 4]);
        assert_eq!(delays[5], delays[6]);

        let mut retry = 20;
        let healthy = schedule.delay(stagger, Some(200), 100, &mut retry);
        assert!((40..=50).contains(&healthy.as_secs()));
        assert_eq!(schedule.delay(stagger, None, 100, &mut retry).as_secs(), 1);
        assert_eq!(schedule.delay(stagger, None, 100, &mut retry).as_secs(), 2);
    }

    #[test]
    fn respects_short_deadlines_and_allows_the_legacy_cadence() {
        let schedule = RefreshSchedule::new(300, 20).unwrap();
        let stagger = Stagger {
            scheduled: 1,
            retry: 1,
        };
        let mut retry = 1;
        for (expiry, expected) in [(99, 1), (100, 1), (102, 1), (104, 2), (109, 4)] {
            assert_eq!(
                schedule
                    .delay(stagger, Some(expiry), 100, &mut retry)
                    .as_secs(),
                expected
            );
        }
        assert!(schedule.with_stagger_percent(51).is_err());
        assert_eq!(
            schedule
                .with_stagger_percent(50)
                .unwrap()
                .delay(stagger, Some(104), 100, &mut retry)
                .as_secs(),
            1
        );
        let legacy = schedule.with_stagger_percent(0).unwrap();
        assert_eq!(
            legacy.delay(stagger, Some(900), 100, &mut retry).as_secs(),
            300
        );
        assert_eq!(
            legacy.delay(stagger, Some(200), 100, &mut retry).as_secs(),
            50
        );
        for expected in [1, 2, 4, 8, 16, 20, 20] {
            assert_eq!(
                legacy.delay(stagger, None, 100, &mut retry).as_secs(),
                expected
            );
        }
    }

    #[test]
    fn distributes_scheduled_and_capped_retry_attempts_across_a_thousand_machines() {
        let schedule = RefreshSchedule::new(300, 100).unwrap();
        let mut scheduled = BTreeMap::new();
        let mut retry = BTreeMap::new();
        for machine in 0..1_000 {
            let stagger = Stagger::new("fixture-org", &format!("machine-{machine}"));
            let healthy = schedule.delay(stagger, Some(1_000), 100, &mut 1).as_secs();
            let outage = schedule.delay(stagger, None, 100, &mut 100).as_secs();
            assert!((240..=300).contains(&healthy));
            assert!((80..=100).contains(&outage));
            *scheduled.entry(healthy).or_insert(0) += 1;
            *retry.entry(outage).or_insert(0) += 1;
        }
        assert_eq!(scheduled.len(), 61);
        assert_eq!(retry.len(), 21);
        assert!(scheduled.values().all(|&machines| machines < 40));
        assert!(retry.values().all(|&machines| machines < 80));
    }
}
