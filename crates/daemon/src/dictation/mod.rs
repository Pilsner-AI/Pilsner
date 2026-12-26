//! Dictation buffers and transcriptions belong to one authenticated socket.
mod buffer;
mod transcribe;

use super::*;
use crate::{
    access::Principal,
    speech_settings::{Backend, Kind},
};
use buffer::Buffer;
use tokio::{
    sync::{Semaphore, SemaphorePermit},
    task::{AbortHandle, JoinSet},
    time::Instant,
};

const MAX_STREAMS: usize = 2;
const IDLE: Duration = Duration::from_secs(120);
const FINISH: Duration = Duration::from_secs(60);
static RECORDINGS: Semaphore = Semaphore::const_new(8);
static PROCESSES: Semaphore = Semaphore::const_new(2);
// A preview may use one idle worker, never both transcription slots.
static PREVIEWS: Semaphore = Semaphore::const_new(1);

pub(super) async fn recognize(command: &Backend, rate: u32, pcm: Vec<u8>) -> Result<String> {
    let _permit = PROCESSES.try_acquire().context("transcriber busy")?;
    transcribe::recognize(command, rate, pcm).await
}

struct Stream {
    command: Backend,
    partials: bool,
    buffer: Option<Buffer>,
    task: Option<AbortHandle>,
    deadline: Instant,
    final_seq: Option<u32>,
    _permit: SemaphorePermit<'static>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[derive(Default)]
pub(super) struct Session {
    streams: HashMap<String, Stream>,
    jobs: JoinSet<Result<String>>,
}

pub(super) struct Outcome {
    id: String,
    command: Backend,
    partial: bool,
    result: Result<String>,
}

fn frame(kind: &str, payload: Value) -> Value {
    json!({"type":"session","message":{"type":kind,"payload":payload}})
}

fn error(id: &str, message: &str, retryable: bool) -> Value {
    frame(
        "dictation_stream_error",
        json!({"dictationId":id,"error":message,"retryable":retryable}),
    )
}

fn ack(id: &str, n: i64) -> Value {
    frame("dictation_stream_ack", json!({"dictationId":id,"ackSeq":n}))
}

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "dictation_stream_start"
            | "dictation_stream_chunk"
            | "dictation_stream_finish"
            | "dictation_stream_cancel"
    )
}

fn authorize(host: &Host, actor: &Principal) -> Result<()> {
    actor.check(host.policy.as_ref(), "connect", &Value::Null)?;
    actor.check(host.policy.as_ref(), "voice.transcribe", &Value::Null)
}

impl Session {
    pub(super) async fn receive(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        message: &Value,
    ) -> Option<Value> {
        let Some(id) = message["dictationId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
        else {
            return Some(error("", "Invalid dictation identifier", false));
        };
        let kind = message["type"].as_str().unwrap_or("");
        if kind == "dictation_stream_cancel" {
            self.streams.remove(id);
            return None;
        }
        if kind == "dictation_stream_start" {
            self.streams.remove(id);
            let (command, partials) = {
                let config = host.config.read().await;
                let backend = config.speech_backend(Kind::Dictation);
                let partials =
                    config.dictation_partials && matches!(backend, Some(Backend::Local(_)));
                (backend, partials)
            };
            let Some(command) = command.filter(|_| authorize(host, actor).is_ok()) else {
                return Some(error(id, "Dictation is unavailable", false));
            };
            if self.streams.len() >= MAX_STREAMS {
                return Some(error(id, "Too many dictation streams", true));
            }
            let Ok(permit) = RECORDINGS.try_acquire() else {
                return Some(error(id, "Dictation is busy", true));
            };
            let Ok(buffer) = Buffer::new(message["format"].as_str().unwrap_or("")) else {
                return Some(error(id, "Unsupported dictation audio format", false));
            };
            self.streams.insert(
                id.to_owned(),
                Stream {
                    command,
                    partials,
                    buffer: Some(buffer),
                    task: None,
                    deadline: Instant::now() + IDLE,
                    final_seq: None,
                    _permit: permit,
                },
            );
            return Some(ack(id, -1));
        }
        let Some(stream) = self.streams.get_mut(id) else {
            return Some(error(id, "Dictation stream not started", true));
        };
        let result = stream
            .accept(&mut self.jobs, host, actor, id, message)
            .await;
        Some(match result {
            Ok(frame) => frame,
            Err((message, retryable)) => {
                self.streams.remove(id);
                error(id, message, retryable)
            }
        })
    }

    // The socket races this future with incoming traffic. Never consume a
    // completed transcript across another await: cancellation would lose it.
    pub(super) async fn next(&mut self) -> Outcome {
        loop {
            let deadline = self.streams.values().map(|s| s.deadline).min();
            let (id, result) = tokio::select! {
                _=async {
                    match deadline {
                        Some(at)=>tokio::time::sleep_until(at).await,
                        None=>std::future::pending().await,
                    }
                }=>{
                    let Some((id,_))=self.streams.iter().find(|(_,s)|s.deadline<=Instant::now()) else { continue };
                    (id.clone(),Err(anyhow::anyhow!("dictation timed out")))
                }
                completed=self.jobs.join_next_with_id(), if !self.jobs.is_empty()=>{
                    let (job,result)=match completed {
                        Some(Ok(pair))=>pair,
                        Some(Err(error))=>(error.id(),Err(anyhow::anyhow!("transcriber stopped"))),
                        None=>continue,
                    };
                    // Match the task, not an ID a client may reuse after cancel.
                    let Some((id,stream))=self.streams.iter_mut().find(|(_,s)|s.task.as_ref().is_some_and(|t|t.id()==job)) else {continue};
                    // An interim job borrows a snapshot; only the final job
                    // takes the recording. A failed preview is disposable.
                    if stream.buffer.is_some() {
                        stream.task = None;
                        if !matches!(&result, Ok(text) if !text.is_empty()) {
                            continue;
                        }
                        return Outcome {
                            id: id.clone(), command: stream.command.clone(),
                            partial: true, result,
                        };
                    }
                    (id.clone(),result)
                }
            };
            if let Some(stream) = self.streams.remove(&id) {
                return Outcome {
                    id,
                    command: stream.command.clone(),
                    partial: false,
                    result,
                };
            }
        }
    }
}

impl Outcome {
    pub(super) async fn response(self, host: &Host, actor: &Principal) -> Option<Value> {
        let config = host.config.read().await;
        if authorize(host, actor).is_err()
            || config.speech_backend(Kind::Dictation).as_ref() != Some(&self.command)
        {
            return (!self.partial).then(|| error(&self.id, "Dictation is unavailable", false));
        }
        if self.partial && !config.dictation_partials {
            return None;
        }
        Some(match self.result {
            Ok(text) => frame(
                if self.partial {
                    "dictation_stream_partial"
                } else {
                    "dictation_stream_final"
                },
                json!({"dictationId":self.id,"text":text}),
            ),
            Err(_) => error(&self.id, "Dictation could not be completed", true),
        })
    }
}

type Refusal = (&'static str, bool);

impl Stream {
    async fn accept(
        &mut self,
        jobs: &mut JoinSet<Result<String>>,
        host: &Arc<Host>,
        actor: &Principal,
        id: &str,
        message: &Value,
    ) -> std::result::Result<Value, Refusal> {
        let seq = |key: &str| {
            message[key]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or(("Invalid dictation sequence", false))
        };
        let now = Instant::now();
        if self.deadline <= now {
            return Err(("Dictation stream expired", true));
        }
        let accepted = |deadline: Instant| {
            frame(
                "dictation_stream_finish_accepted",
                json!({"dictationId":id,"timeoutMs":(deadline-now).as_millis().max(1)}),
            )
        };
        // A late retransmission must not start a second process or cancel
        // the accepted transcription. Never extend the original deadline.
        let Some(buffer) = self.buffer.as_mut() else {
            let last = self.final_seq.ok_or(("Missing dictation sequence", true))?;
            return match message["type"].as_str() {
                Some("dictation_stream_chunk") if seq("seq")? <= last => Ok(ack(id, last.into())),
                Some("dictation_stream_finish") if seq("finalSeq")? == last => {
                    Ok(accepted(self.deadline))
                }
                _ => Err(("Inconsistent dictation sequence", false)),
            };
        };
        let reply = if message["type"] == "dictation_stream_chunk" {
            let index = seq("seq")?;
            let format = message["format"]
                .as_str()
                .ok_or(("Missing dictation format", false))?;
            let audio = message["audio"]
                .as_str()
                .ok_or(("Missing dictation chunk", false))?;
            let n = buffer
                .push(index, format, audio)
                .map_err(|_| ("Invalid dictation audio chunk", false))?;
            if self.final_seq.is_none() {
                self.deadline = now + IDLE;
            }
            ack(id, n)
        } else {
            let last = seq("finalSeq")?;
            buffer
                .finish(last)
                .map_err(|_| ("Missing or inconsistent dictation audio", true))?;
            if self.final_seq.is_none() {
                // Invalidate the task identity immediately, even when finish
                // is still waiting for a missing segment.
                if let Some(preview) = self.task.take() {
                    preview.abort();
                }
                self.final_seq = Some(last);
                self.deadline = now + FINISH;
            }
            accepted(self.deadline)
        };
        if buffer.ready() {
            if authorize(host, actor).is_err()
                || host
                    .config
                    .read()
                    .await
                    .speech_backend(Kind::Dictation)
                    .as_ref()
                    != Some(&self.command)
            {
                return Err(("Dictation is unavailable", false));
            }
            if jobs.len() >= 8 {
                return Err(("Dictation is busy", true));
            }
            let audio = self
                .buffer
                .take()
                .ok_or(("Missing dictation audio", true))?;
            let command = self.command.clone();
            let host = host.clone();
            let actor = actor.clone();
            let deadline = self.deadline;
            self.task = Some(jobs.spawn(async move {
                // An aborted preview may still be releasing its process slot.
                let permit = tokio::time::timeout_at(deadline, PROCESSES.acquire()).await??;
                let (_permit, audio) =
                    tokio::task::spawn_blocking(move || (permit, audio.into_pcm())).await?;
                let (rate, pcm) = audio?;
                if pcm.is_empty() {
                    return Ok(String::new());
                }
                authorize(&host, &actor)?;
                ensure!(
                    host.config
                        .read()
                        .await
                        .speech_backend(Kind::Dictation)
                        .as_ref()
                        == Some(&command),
                    "dictation command changed"
                );
                transcribe::recognize(&command, rate, pcm).await
            }));
        } else if self.partials
            && self.task.is_none()
            && jobs.len() < 8
            && let Some((rate, pcm)) = buffer.partial()
            && let Ok(preview) = PREVIEWS.try_acquire()
            && let Ok(worker) = PROCESSES.try_acquire()
        {
            let config = host.config.read().await;
            if config.dictation_partials
                && config.speech_backend(Kind::Dictation).as_ref() == Some(&self.command)
                && authorize(host, actor).is_ok()
            {
                let command = self.command.clone();
                self.task = Some(jobs.spawn(async move {
                    let _permits = (preview, worker);
                    transcribe::recognize(&command, rate, pcm).await
                }));
            }
        }
        Ok(reply)
    }
}
