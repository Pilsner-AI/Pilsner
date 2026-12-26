//! Host-owned provider updates with bounded output and reconnect snapshots.
use crate::Host;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::Child,
    sync::Semaphore,
    time::{MissedTickBehavior, interval, timeout},
};

pub(crate) const PROGRESS: &str = "provider.installation.update.progress";
pub(crate) const CLEARED: &str = "provider.installation.update.cleared";
const LIMIT: usize = 48 * 1024;
const ENTRIES: usize = 128;
const JOBS: u32 = 4;
const RECORDS: usize = 64;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Command {
    pub program: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
}

impl Command {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.program.is_absolute()
                && self.args.len() <= 32
                && self
                    .args
                    .iter()
                    .all(|arg| arg.len() <= 2048 && !arg.contains('\0')),
            "invalid provider updateCommand"
        );
        Ok(())
    }

    fn spawn(self, home: &std::path::Path) -> std::io::Result<Child> {
        tokio::process::Command::new(self.program)
            .args(self.args)
            .env_clear()
            .current_dir(home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
    }
}

struct Update {
    operation: Value,
    output: Output,
}
impl Update {
    fn snapshot(&self) -> Value {
        let mut value = json!({"operation":self.operation,"output":self.output.items});
        if self.output.truncated {
            value["truncated"] = json!(true);
        }
        value
    }
}

#[derive(Default)]
struct Output {
    items: VecDeque<Piece>,
    bytes: usize,
    truncated: bool,
}

#[derive(Clone, Serialize)]
struct Piece {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
}

impl Output {
    fn push(&mut self, piece: Piece) {
        self.bytes += piece.text.len();
        self.items.push_back(piece);
        while self.bytes > LIMIT || self.items.len() > ENTRIES {
            self.bytes -= self
                .items
                .pop_front()
                .expect("exceeded nonzero limit")
                .text
                .len();
            self.truncated = true;
        }
    }
}

#[derive(Default)]
struct State {
    sequence: u64,
    updates: HashMap<String, Update>,
}

pub(super) struct Updates {
    state: Mutex<State>,
    jobs: Arc<Semaphore>,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            state: Default::default(),
            jobs: Arc::new(Semaphore::new(JOBS as usize)),
        }
    }
}

impl State {
    fn publish(&mut self, host: &Host, kind: &str, payload: Value) {
        self.sequence += 1;
        let _ = host.events.send(json!({
            "providerInstallationUpdate":{"sequence":self.sequence,"type":kind,"payload":payload}
        }));
    }
}

impl Updates {
    pub fn snapshot(&self, provider: &str) -> (u64, Value) {
        let state = self.state.lock().expect("provider update state");
        let update = state
            .updates
            .get(provider)
            .map_or(Value::Null, Update::snapshot);
        (state.sequence, update)
    }

    pub fn clear_failed(&self, host: &Host, provider: &str) {
        let mut state = self.state.lock().expect("provider update state");
        if let Some(update) = state.updates.get(provider)
            && update.operation["status"] == "failed"
        {
            let payload = json!({"provider":provider,"operationId":update.operation["id"]});
            state.updates.remove(provider);
            state.publish(host, CLEARED, payload);
        }
    }

    pub(super) async fn shutdown(&self) {
        let _ = self.jobs.acquire_many(JOBS).await;
    }
}

pub(crate) async fn start(host: &Arc<Host>, provider: &str) -> Result<Value> {
    let stopping = host.stop.subscribe();
    let config = host.config.read().await;
    let available = config
        .providers
        .get(provider)
        .filter(|provider| !provider.disabled)
        .and_then(|provider| provider.update_command.clone());
    let updates = &host.provider_updates;
    let mut state = updates.state.lock().expect("provider update state");
    if let Some(update) = state.updates.get(provider)
        && update.operation["status"] == "running"
    {
        return Ok(update.snapshot());
    }
    let command = available
        .ok_or_else(|| anyhow::anyhow!("This provider does not support host-managed updates"))?;
    ensure!(!*stopping.borrow(), "The daemon is stopping");
    ensure!(
        state.updates.len() < RECORDS || state.updates.contains_key(provider),
        "Provider update history is full"
    );
    let permit = updates
        .jobs
        .clone()
        .try_acquire_owned()
        .map_err(|_| anyhow::anyhow!("Provider updates are busy"))?;
    let operation = json!({
        "status":"running","id":uuid::Uuid::new_v4(),
        "startedAt":chrono::Utc::now().to_rfc3339()
    });
    let record = Update {
        operation: operation.clone(),
        output: Default::default(),
    };
    let snapshot = record.snapshot();
    state.updates.insert(provider.to_owned(), record);
    state.publish(
        host,
        PROGRESS,
        json!({"provider":provider,"operation":operation,"output":[]}),
    );
    let host = host.clone();
    let provider = provider.to_owned();
    tokio::spawn(async move {
        let _permit = permit;
        run(host, provider, command, stopping).await;
    });
    Ok(snapshot)
}

fn publish(
    host: &Host,
    provider: &str,
    pending: &mut Output,
    outcome: Option<Result<(), &'static str>>,
) {
    if pending.items.is_empty() && outcome.is_none() {
        return;
    }
    let mut state = host
        .provider_updates
        .state
        .lock()
        .expect("provider update state");
    let record = state
        .updates
        .get_mut(provider)
        .expect("running provider update");
    let delta = std::mem::take(pending);
    record.output.truncated |= delta.truncated;
    for piece in &delta.items {
        record.output.push(piece.clone());
    }
    if let Some(outcome) = outcome {
        record.operation["finishedAt"] = json!(chrono::Utc::now().to_rfc3339());
        record.operation["status"] = json!(if outcome.is_ok() {
            "succeeded"
        } else {
            "failed"
        });
        if let Err(message) = outcome {
            record.operation["message"] = json!(message);
        }
    }
    let payload = json!({"provider":provider,"operation":record.operation,"output":delta.items});
    state.publish(host, PROGRESS, payload);
}

async fn run(
    host: Arc<Host>,
    provider: String,
    command: Command,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut pending = Output::default();
    let Ok(mut child) = command.spawn(&host.home) else {
        publish(
            &host,
            &provider,
            &mut pending,
            Some(Err("Could not start provider updater")),
        );
        return;
    };
    let mut out = child.stdout.take().expect("piped provider output");
    let mut err = child.stderr.take().expect("piped provider errors");
    let mut stdout = Pipe::default();
    let mut stderr = Pipe::default();
    let outcome = tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => Err("The daemon is stopping"),
        result = timeout(Duration::from_secs(120), async {
            let mut flush = interval(Duration::from_millis(125));
            flush.set_missed_tick_behavior(MissedTickBehavior::Skip);
            while !stdout.eof || !stderr.eof {
                tokio::select! {
                    _ = flush.tick() => publish(&host, &provider, &mut pending, None),
                    chunk = stdout.read(&mut out, "stdout"), if !stdout.eof => {
                        if let Some(piece) = chunk.map_err(|_| "Could not read provider updater output")? {
                            pending.push(piece);
                        }
                    }
                    chunk = stderr.read(&mut err, "stderr"), if !stderr.eof => {
                        if let Some(piece) = chunk.map_err(|_| "Could not read provider updater output")? {
                            pending.push(piece);
                        }
                    }
                }
            }
            let status = child.wait().await.map_err(|_| "Could not wait for provider updater")?;
            if status.success() { Ok(()) } else { Err("Provider updater exited unsuccessfully") }
        }) => result.unwrap_or(Err("Provider updater timed out")),
    };
    if outcome.is_err() {
        let _ = child.kill().await;
    }
    publish(&host, &provider, &mut pending, Some(outcome));
}

#[derive(Default)]
struct Pipe {
    pending: Vec<u8>,
    eof: bool,
}

impl Pipe {
    async fn read(
        &mut self,
        source: &mut (impl tokio::io::AsyncRead + Unpin),
        kind: &'static str,
    ) -> std::io::Result<Option<Piece>> {
        let mut buffer = [0; 4096];
        let count = source.read(&mut buffer).await?;
        self.eof = count == 0;
        self.pending.extend_from_slice(&buffer[..count]);
        let mut end = self.pending.len();
        if !self.eof
            && let Some(last) = self.pending.utf8_chunks().last()
            && std::str::from_utf8(last.invalid()).is_err_and(|error| error.error_len().is_none())
        {
            // Carry only a trailing incomplete UTF-8 sequence across reads.
            end -= last.invalid().len();
        }
        let text = String::from_utf8_lossy(&self.pending[..end]).into_owned();
        self.pending.drain(..end);
        Ok((!text.is_empty()).then_some(Piece { kind, text }))
    }
}
