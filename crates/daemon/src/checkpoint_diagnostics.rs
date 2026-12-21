//! Opt-in SQLite aggregates and recent slow writes for disposable workload diagnostics.
use serde::Serialize;
use std::{
    collections::VecDeque,
    io::Write,
    panic::Location,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const BUCKETS_US: [u64; 8] = [
    250, 1_000, 4_000, 16_000, 64_000, 256_000, 1_000_000, 5_000_000,
];
const SLOW_WRITER_THRESHOLD: Duration = Duration::from_millis(16);
const SLOW_WRITER_CAPACITY: usize = 64;
const SLOW_CHECKPOINT_THRESHOLD: Duration = Duration::from_millis(16);
const SLOW_CHECKPOINT_CAPACITY: usize = 64;

fn micros(elapsed: Duration) -> u64 {
    elapsed.as_micros().try_into().unwrap_or(u64::MAX)
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Latencies {
    count: u64,
    sum_us: u64,
    max_us: u64,
    buckets: [u64; BUCKETS_US.len() + 1],
}

impl Latencies {
    fn record(&mut self, elapsed: Duration) {
        let us = micros(elapsed);
        let index = BUCKETS_US.partition_point(|upper| *upper < us);
        self.count = self.count.saturating_add(1);
        self.sum_us = self.sum_us.saturating_add(us);
        self.max_us = self.max_us.max(us);
        self.buckets[index] = self.buckets[index].saturating_add(1);
    }
}

#[derive(Clone, Default, Serialize)]
struct Checkpoints {
    complete: Latencies,
    incomplete: Latencies,
    busy: Latencies,
    error: Latencies,
}

impl Checkpoints {
    fn record(&mut self, outcome: CheckpointResult, time: Duration) {
        use CheckpointResult::{Busy, Complete, Error, Incomplete};
        match outcome {
            Complete => &mut self.complete,
            Incomplete => &mut self.incomplete,
            Busy => &mut self.busy,
            Error => &mut self.error,
        }
        .record(time);
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum CheckpointKind {
    Passive,
    Truncate,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum CheckpointResult {
    Complete,
    Incomplete,
    Busy,
    Error,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SlowCheckpoint {
    finished_at_us: u64,
    duration_us: u64,
    kind: CheckpointKind,
    result: CheckpointResult,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Stats {
    passive: Checkpoints,
    trim: Checkpoints,
    writer_queue: Latencies,
    writer_work: Latencies,
}

#[derive(Clone, Serialize)]
struct WriterSource {
    file: &'static str,
    line: u32,
}

impl From<&'static Location<'static>> for WriterSource {
    fn from(location: &'static Location<'static>) -> Self {
        let file = location.file();
        Self {
            file: file.rsplit(['/', '\\']).next().unwrap_or(file),
            line: location.line(),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SlowWrite {
    finished_at_us: u64,
    queue_us: u64,
    work_us: u64,
    source: WriterSource,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TurnWrite {
    finished_at_us: u64,
    terminal: bool,
    sql_us: u64,
    commit_us: u64,
    post_commit_us: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EnqueueWrite {
    finished_at_us: u64,
    sql_us: u64,
    commit_us: u64,
    post_commit_us: u64,
}

pub(super) struct EnqueueSample<'a> {
    diagnostics: &'a CheckpointDiagnostics,
    timing: pilsner_storage::TurnWriteTiming,
    committed: Instant,
}

impl Drop for EnqueueSample<'_> {
    fn drop(&mut self) {
        self.diagnostics
            .record_enqueue(&self.timing, self.committed, Instant::now());
    }
}

struct Evidence {
    stats: Stats,
    recent: VecDeque<SlowWrite>,
    recent_turns: VecDeque<TurnWrite>,
    recent_enqueues: VecDeque<EnqueueWrite>,
    recent_checkpoints: VecDeque<SlowCheckpoint>,
}

pub(super) struct CheckpointDiagnostics {
    origin: Instant,
    evidence: Mutex<Evidence>,
}

impl Default for CheckpointDiagnostics {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            evidence: Mutex::new(Evidence {
                stats: Stats::default(),
                recent: VecDeque::with_capacity(SLOW_WRITER_CAPACITY),
                recent_turns: VecDeque::with_capacity(SLOW_WRITER_CAPACITY),
                recent_enqueues: VecDeque::with_capacity(SLOW_WRITER_CAPACITY),
                recent_checkpoints: VecDeque::with_capacity(SLOW_CHECKPOINT_CAPACITY),
            }),
        }
    }
}

impl CheckpointDiagnostics {
    pub(super) fn from_env() -> Option<Arc<Self>> {
        (std::env::var_os("PILSNER_CHECKPOINT_DIAGNOSTICS").as_deref()
            == Some(std::ffi::OsStr::new("1")))
        .then(|| Arc::new(Self::default()))
    }

    pub(super) fn writer(
        &self,
        source: &'static Location<'static>,
        queued: Instant,
        started: Instant,
        finished: Instant,
    ) {
        let queue = started.duration_since(queued);
        let work = finished.duration_since(started);
        if let Ok(mut evidence) = self.evidence.lock() {
            evidence.stats.writer_queue.record(queue);
            evidence.stats.writer_work.record(work);
            if queue >= SLOW_WRITER_THRESHOLD || work >= SLOW_WRITER_THRESHOLD {
                if evidence.recent.len() == SLOW_WRITER_CAPACITY {
                    evidence.recent.pop_front();
                }
                evidence.recent.push_back(SlowWrite {
                    finished_at_us: micros(finished.duration_since(self.origin)),
                    queue_us: micros(queue),
                    work_us: micros(work),
                    source: source.into(),
                });
            }
        }
    }

    pub(super) fn passive(
        &self,
        outcome: anyhow::Result<pilsner_storage::CheckpointOutcome>,
        time: Duration,
    ) {
        let finished = Instant::now();
        use pilsner_storage::CheckpointOutcome::{Busy, Complete, Incomplete};
        let result = match outcome {
            Ok(Complete) => CheckpointResult::Complete,
            Ok(Incomplete) => CheckpointResult::Incomplete,
            Ok(Busy) => CheckpointResult::Busy,
            Err(_) => CheckpointResult::Error,
        };
        self.record_checkpoint(CheckpointKind::Passive, result, time, finished);
    }

    pub(super) fn turn_write(
        &self,
        timing: pilsner_storage::TurnWriteTiming,
        committed: Instant,
        terminal: bool,
    ) {
        self.record_turn_write(timing, committed, Instant::now(), terminal);
    }

    fn record_turn_write(
        &self,
        timing: pilsner_storage::TurnWriteTiming,
        committed: Instant,
        finished: Instant,
        terminal: bool,
    ) {
        let post_commit = finished.duration_since(committed);
        if timing.sql + timing.commit + post_commit < SLOW_WRITER_THRESHOLD {
            return;
        }
        if let Ok(mut evidence) = self.evidence.lock() {
            if evidence.recent_turns.len() == SLOW_WRITER_CAPACITY {
                evidence.recent_turns.pop_front();
            }
            evidence.recent_turns.push_back(TurnWrite {
                finished_at_us: micros(finished.duration_since(self.origin)),
                terminal,
                sql_us: micros(timing.sql),
                commit_us: micros(timing.commit),
                post_commit_us: micros(post_commit),
            });
        }
    }

    pub(super) fn enqueue(&self, timing: pilsner_storage::TurnWriteTiming) -> EnqueueSample<'_> {
        EnqueueSample {
            diagnostics: self,
            timing,
            committed: Instant::now(),
        }
    }

    fn record_enqueue(
        &self,
        timing: &pilsner_storage::TurnWriteTiming,
        committed: Instant,
        finished: Instant,
    ) {
        let post_commit = finished.duration_since(committed);
        if timing.sql + timing.commit + post_commit < SLOW_WRITER_THRESHOLD {
            return;
        }
        if let Ok(mut evidence) = self.evidence.lock() {
            if evidence.recent_enqueues.len() == SLOW_WRITER_CAPACITY {
                evidence.recent_enqueues.pop_front();
            }
            evidence.recent_enqueues.push_back(EnqueueWrite {
                finished_at_us: micros(finished.duration_since(self.origin)),
                sql_us: micros(timing.sql),
                commit_us: micros(timing.commit),
                post_commit_us: micros(post_commit),
            });
        }
    }

    pub(super) fn trim(&self, outcome: &anyhow::Result<bool>, time: Duration) {
        let finished = Instant::now();
        let result = match outcome {
            Ok(true) => CheckpointResult::Complete,
            Ok(false) => CheckpointResult::Busy,
            Err(_) => CheckpointResult::Error,
        };
        self.record_checkpoint(CheckpointKind::Truncate, result, time, finished);
    }

    fn record_checkpoint(
        &self,
        kind: CheckpointKind,
        result: CheckpointResult,
        time: Duration,
        finished: Instant,
    ) {
        if let Ok(mut evidence) = self.evidence.lock() {
            match kind {
                CheckpointKind::Passive => &mut evidence.stats.passive,
                CheckpointKind::Truncate => &mut evidence.stats.trim,
            }
            .record(result, time);
            if time < SLOW_CHECKPOINT_THRESHOLD {
                return;
            }
            let finished_at_us = micros(finished.duration_since(self.origin));
            let records = &mut evidence.recent_checkpoints;
            // Checkpoints can finish on different threads before recording.
            let mut index = records.partition_point(|row| row.finished_at_us <= finished_at_us);
            if records.len() == SLOW_CHECKPOINT_CAPACITY {
                if index == 0 {
                    return;
                }
                records.pop_front();
                index -= 1;
            }
            records.insert(
                index,
                SlowCheckpoint {
                    finished_at_us,
                    duration_us: micros(time),
                    kind,
                    result,
                },
            );
        }
    }

    pub(super) fn report(&self) {
        let _ = self.write_report(std::io::stderr().lock());
    }

    fn write_report(&self, mut output: impl Write) -> anyhow::Result<()> {
        // Take the snapshot before serializing or writing to stderr.
        let (stats, recent, turns, enqueues, checkpoints) = match self.evidence.lock() {
            Ok(evidence) => (
                evidence.stats.clone(),
                evidence.recent.clone(),
                evidence.recent_turns.clone(),
                evidence.recent_enqueues.clone(),
                evidence.recent_checkpoints.clone(),
            ),
            Err(_) => return Ok(()),
        };
        let summary = serde_json::json!({
            "event": "sqlite_checkpoint_diagnostics",
            "format": 1,
            "bucketUpperUs": BUCKETS_US,
            "metrics": stats,
        });
        writeln!(output, "{summary}")?;
        let slow_writer = serde_json::json!({
            "event": "sqlite_slow_writer",
            "format": 1,
            "thresholdUs": micros(SLOW_WRITER_THRESHOLD),
            "capacity": SLOW_WRITER_CAPACITY,
            "records": recent,
        });
        writeln!(output, "sqlite_slow_writer {slow_writer}")?;
        let turn_writes = serde_json::json!({
            "event": "sqlite_slow_turn_write",
            "format": 1,
            "thresholdUs": micros(SLOW_WRITER_THRESHOLD),
            "capacity": SLOW_WRITER_CAPACITY,
            "records": turns,
        });
        writeln!(output, "sqlite_slow_turn_write {turn_writes}")?;
        let enqueues =
            serde_json::json!({"event":"sqlite_slow_enqueue", "format":1, "rows":enqueues});
        writeln!(output, "sqlite_slow_enqueue {enqueues}")?;
        let slow_checkpoints = serde_json::json!({
            "event":"sqlite_slow_checkpoint", "format":1,
            "thresholdUs":micros(SLOW_CHECKPOINT_THRESHOLD),
            "capacity":SLOW_CHECKPOINT_CAPACITY,"records":checkpoints,
        });
        writeln!(output, "sqlite_slow_checkpoint {slow_checkpoints}")?;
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
        let queued = diagnostics.origin;
        let started = queued + Duration::from_micros(250);
        diagnostics.writer(
            Location::caller(),
            queued,
            started,
            started + Duration::from_micros(251),
        );
        diagnostics.passive(Ok(CheckpointOutcome::Incomplete), Duration::from_millis(8));
        diagnostics.passive(
            Err(anyhow::anyhow!("private text")),
            Duration::from_millis(16),
        );
        diagnostics.trim(&Ok(false), Duration::from_millis(24));
        diagnostics.trim(&Ok(true), Duration::from_millis(260));
        let mut report = Vec::new();
        diagnostics.write_report(&mut report)?;
        let report = String::from_utf8(report)?;
        let mut lines = report.lines();
        let summary: serde_json::Value = serde_json::from_str(lines.next().unwrap())?;
        let metrics = &summary["metrics"];
        assert_eq!(metrics["writerQueue"]["buckets"][0], 1);
        assert_eq!(metrics["writerWork"]["buckets"][1], 1);
        assert_eq!(metrics["passive"]["incomplete"]["count"], 1);
        assert_eq!(metrics["passive"]["error"]["count"], 1);
        assert_eq!(metrics["trim"]["busy"]["maxUs"], 24000);
        assert_eq!(metrics["trim"]["complete"]["sumUs"], 260000);
        assert!(!report.contains("private text"));
        let slow = slow_writer_line(lines.next().unwrap())?;
        assert_eq!(slow["records"], serde_json::json!([]));
        assert!(lines.next().unwrap().starts_with("sqlite_slow_turn_write "));
        assert_eq!(
            slow_enqueue_line(lines.next().unwrap())?["rows"],
            serde_json::json!([])
        );
        assert!(lines.next().unwrap().starts_with("sqlite_slow_checkpoint "));
        assert!(lines.next().is_none());
        Ok(())
    }

    #[test]
    fn slow_checkpoints_keep_latest_completions_on_the_writer_clock() -> anyhow::Result<()> {
        let diagnostics = CheckpointDiagnostics::default();
        for index in (1..=66).rev() {
            diagnostics.record_checkpoint(
                if index % 2 == 0 {
                    CheckpointKind::Passive
                } else {
                    CheckpointKind::Truncate
                },
                CheckpointResult::Busy,
                SLOW_CHECKPOINT_THRESHOLD,
                diagnostics.origin + Duration::from_secs(index),
            );
        }
        let mut report = Vec::new();
        diagnostics.write_report(&mut report)?;
        let report = String::from_utf8(report)?;
        let records: serde_json::Value = serde_json::from_str(
            report
                .lines()
                .last()
                .unwrap()
                .strip_prefix("sqlite_slow_checkpoint ")
                .unwrap(),
        )?;
        assert_eq!(records["thresholdUs"], 16000);
        assert_eq!(records["capacity"], 64);
        let rows = records["records"].as_array().unwrap();
        assert_eq!(rows.len(), 64);
        assert_eq!(
            rows[0],
            serde_json::json!({"finishedAtUs":3000000,"durationUs":16000,"kind":"truncate","result":"busy"})
        );
        assert_eq!(
            rows[63],
            serde_json::json!({"finishedAtUs":66000000,"durationUs":16000,"kind":"passive","result":"busy"})
        );
        assert!(
            rows.windows(2)
                .all(|pair| pair[0]["finishedAtUs"].as_u64() < pair[1]["finishedAtUs"].as_u64())
        );
        Ok(())
    }

    #[test]
    fn slow_turn_phases_align_with_writer_clock() -> anyhow::Result<()> {
        let diagnostics = CheckpointDiagnostics::default();
        let committed = diagnostics.origin + Duration::from_millis(12);
        diagnostics.record_turn_write(
            pilsner_storage::TurnWriteTiming {
                sql: Duration::from_millis(4),
                commit: Duration::from_millis(8),
            },
            committed,
            committed + Duration::from_millis(6),
            true,
        );
        let mut report = Vec::new();
        diagnostics.write_report(&mut report)?;
        let report = String::from_utf8(report)?;
        let line = report.lines().nth(2).unwrap();
        let row: serde_json::Value =
            serde_json::from_str(line.strip_prefix("sqlite_slow_turn_write ").unwrap())?;
        assert_eq!(
            row["records"],
            serde_json::json!([{
                "finishedAtUs":18000,"terminal":true,"sqlUs":4000,"commitUs":8000,"postCommitUs":6000
            }])
        );
        Ok(())
    }

    fn slow_writer_line(line: &str) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::from_str(
            line.strip_prefix("sqlite_slow_writer ").unwrap(),
        )?)
    }

    fn slow_enqueue_line(line: &str) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::from_str(
            line.strip_prefix("sqlite_slow_enqueue ").unwrap(),
        )?)
    }

    #[test]
    fn slow_enqueues_keep_only_bounded_phase_timings() -> anyhow::Result<()> {
        let diagnostics = CheckpointDiagnostics::default();
        let timing = pilsner_storage::TurnWriteTiming {
            sql: Duration::from_millis(4),
            commit: Duration::from_millis(8),
        };
        diagnostics.record_enqueue(&timing, diagnostics.origin, diagnostics.origin);
        for index in 0..SLOW_WRITER_CAPACITY + 2 {
            let committed = diagnostics.origin + Duration::from_secs(index as u64);
            diagnostics.record_enqueue(&timing, committed, committed + Duration::from_millis(4));
        }
        let mut report = Vec::new();
        diagnostics.write_report(&mut report)?;
        let report = String::from_utf8(report)?;
        let event = slow_enqueue_line(report.lines().nth(3).unwrap())?;
        assert_eq!(event["event"], "sqlite_slow_enqueue");
        assert_eq!(event["format"], 1);
        assert_eq!(event.as_object().unwrap().len(), 3);
        let rows = event["rows"].as_array().unwrap();
        assert_eq!(rows.len(), SLOW_WRITER_CAPACITY);
        assert_eq!(
            rows[0],
            serde_json::json!({"finishedAtUs":2004000, "sqlUs":4000, "commitUs":8000, "postCommitUs":4000})
        );
        assert_eq!(rows.last().unwrap()["finishedAtUs"], 65004000);
        Ok(())
    }

    #[test]
    fn recent_slow_writes_keep_queue_and_work_samples_in_order() -> anyhow::Result<()> {
        let diagnostics = CheckpointDiagnostics::default();
        let source = Location::caller();
        for index in 0..SLOW_WRITER_CAPACITY + 2 {
            let queued = diagnostics.origin + Duration::from_secs(index as u64);
            let (queue, work) = if index % 2 == 0 {
                (SLOW_WRITER_THRESHOLD, Duration::ZERO)
            } else {
                (Duration::ZERO, SLOW_WRITER_THRESHOLD)
            };
            diagnostics.writer(source, queued, queued + queue, queued + queue + work);
        }
        let mut report = Vec::new();
        diagnostics.write_report(&mut report)?;
        let report = String::from_utf8(report)?;
        let slow = slow_writer_line(report.lines().nth(1).unwrap())?;
        assert_eq!(slow["thresholdUs"], 16000);
        assert_eq!(slow["capacity"], SLOW_WRITER_CAPACITY);
        let records = slow["records"].as_array().unwrap();
        assert_eq!(records.len(), SLOW_WRITER_CAPACITY);
        assert_eq!(records[0]["finishedAtUs"], 2016000);
        assert_eq!(records[0]["queueUs"], 16000);
        assert_eq!(records[0]["workUs"], 0);
        assert_eq!(records[1]["queueUs"], 0);
        assert_eq!(records[1]["workUs"], 16000);
        assert!(records.windows(2).all(|pair| {
            pair[0]["finishedAtUs"].as_u64().unwrap() < pair[1]["finishedAtUs"].as_u64().unwrap()
        }));
        Ok(())
    }

    #[tokio::test]
    async fn slow_write_reports_the_database_call_site() -> anyhow::Result<()> {
        let diagnostics = Arc::new(CheckpointDiagnostics::default());
        let home = tempfile::tempdir()?;
        let path = home.path().join("writer.db");
        let store = pilsner_storage::Store::open(&path)?;
        let database = crate::Database::new(store, &path, None, Some(diagnostics.clone()))?;
        let line = line!() + 1;
        let call = database.call(|_| {
            std::thread::sleep(SLOW_WRITER_THRESHOLD);
            Ok(())
        });
        call.await?;
        let mut report = Vec::new();
        diagnostics.write_report(&mut report)?;
        let report = String::from_utf8(report)?;
        let slow = slow_writer_line(report.lines().nth(1).unwrap())?;
        assert_eq!(
            slow["records"][0]["source"]["file"],
            "checkpoint_diagnostics.rs"
        );
        assert_eq!(slow["records"][0]["source"]["line"], line);
        Ok(())
    }
}
