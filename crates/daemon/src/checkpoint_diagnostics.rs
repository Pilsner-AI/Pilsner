//! Opt-in, process-lifetime SQLite aggregates for disposable workload diagnostics.
use serde::Serialize;
use std::{
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};

const BUCKETS_US: [u64; 8] = [
    250, 1_000, 4_000, 16_000, 64_000, 256_000, 1_000_000, 5_000_000,
];

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Latencies {
    count: u64,
    sum_us: u64,
    max_us: u64,
    buckets: [u64; BUCKETS_US.len() + 1],
}

impl Latencies {
    fn record(&mut self, elapsed: Duration) {
        let us = elapsed.as_micros().try_into().unwrap_or(u64::MAX);
        let index = BUCKETS_US.partition_point(|upper| *upper < us);
        self.count = self.count.saturating_add(1);
        self.sum_us = self.sum_us.saturating_add(us);
        self.max_us = self.max_us.max(us);
        self.buckets[index] = self.buckets[index].saturating_add(1);
    }
}

#[derive(Default, Serialize)]
struct Checkpoints {
    complete: Latencies,
    incomplete: Latencies,
    busy: Latencies,
    error: Latencies,
}

impl Checkpoints {
    fn record(
        &mut self,
        outcome: anyhow::Result<pilsner_storage::CheckpointOutcome>,
        time: Duration,
    ) {
        use pilsner_storage::CheckpointOutcome::{Busy, Complete, Incomplete};
        match outcome {
            Ok(Complete) => &mut self.complete,
            Ok(Incomplete) => &mut self.incomplete,
            Ok(Busy) => &mut self.busy,
            Err(_) => &mut self.error,
        }
        .record(time);
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Stats {
    passive: Checkpoints,
    trim: Checkpoints,
    writer_queue: Latencies,
    writer_work: Latencies,
}

#[derive(Default)]
pub(super) struct CheckpointDiagnostics(Mutex<Stats>);

impl CheckpointDiagnostics {
    pub(super) fn from_env() -> Option<Arc<Self>> {
        (std::env::var_os("PILSNER_CHECKPOINT_DIAGNOSTICS").as_deref()
            == Some(std::ffi::OsStr::new("1")))
        .then(|| Arc::new(Self::default()))
    }

    pub(super) fn writer(&self, queue: Duration, work: Duration) {
        if let Ok(mut stats) = self.0.lock() {
            stats.writer_queue.record(queue);
            stats.writer_work.record(work);
        }
    }

    pub(super) fn passive(
        &self,
        outcome: anyhow::Result<pilsner_storage::CheckpointOutcome>,
        time: Duration,
    ) {
        if let Ok(mut stats) = self.0.lock() {
            stats.passive.record(outcome, time);
        }
    }

    pub(super) fn trim(&self, outcome: &anyhow::Result<bool>, time: Duration) {
        if let Ok(mut stats) = self.0.lock() {
            match outcome {
                Ok(true) => &mut stats.trim.complete,
                Ok(false) => &mut stats.trim.busy,
                Err(_) => &mut stats.trim.error,
            }
            .record(time);
        }
    }

    pub(super) fn report(&self) {
        let _ = self.write_report(std::io::stderr().lock());
    }

    fn write_report(&self, mut output: impl Write) -> anyhow::Result<()> {
        if let Ok(stats) = self.0.lock() {
            let summary = serde_json::json!({
                "event": "sqlite_checkpoint_diagnostics",
                "format": 1,
                "bucketUpperUs": BUCKETS_US,
                "metrics": &*stats,
            });
            writeln!(output, "{summary}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_storage::CheckpointOutcome;

    #[test]
    fn checkpoint_diagnostics_separate_outcomes_without_raw_errors() -> anyhow::Result<()> {
        let diagnostics = CheckpointDiagnostics::default();
        diagnostics.writer(Duration::from_micros(250), Duration::from_micros(251));
        diagnostics.passive(Ok(CheckpointOutcome::Incomplete), Duration::from_millis(8));
        diagnostics.passive(
            Err(anyhow::anyhow!("private text")),
            Duration::from_millis(16),
        );
        diagnostics.trim(&Ok(false), Duration::from_millis(24));
        diagnostics.trim(&Ok(true), Duration::from_millis(260));
        let mut line = Vec::new();
        diagnostics.write_report(&mut line)?;
        let summary: serde_json::Value = serde_json::from_slice(&line)?;
        let metrics = &summary["metrics"];
        assert_eq!(metrics["writerQueue"]["buckets"][0], 1);
        assert_eq!(metrics["writerWork"]["buckets"][1], 1);
        assert_eq!(metrics["passive"]["incomplete"]["count"], 1);
        assert_eq!(metrics["passive"]["error"]["count"], 1);
        assert_eq!(metrics["trim"]["busy"]["maxUs"], 24000);
        assert_eq!(metrics["trim"]["complete"]["sumUs"], 260000);
        assert!(!String::from_utf8(line)?.contains("private text"));
        Ok(())
    }
}
