//! Speech recognition for a selected agent, independent of composer dictation.
use super::{
    segment::{Detector, Event},
    *,
};
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesOrdered};

const FORMAT: &str = "audio/pcm;rate=16000;bits=16";
const RATE: u32 = 16_000;
const MAX_CHUNK: usize = 256 * 1024;
const MAX_PENDING: usize = 2;

pub(super) struct Input {
    command: Command,
    detector: Detector,
    recognition: FuturesOrdered<BoxFuture<'static, Result<String>>>,
}

pub(crate) enum Arrival {
    Playback(Audio),
    Transcript(Result<String>),
}

impl Host {
    async fn input_access(
        &self,
        actor: &Principal,
        agent: &str,
        expected: &Command,
    ) -> Result<bool> {
        let id = agent.to_owned();
        let (workspace, running) = self
            .db
            .call(move |db| {
                let record = db.agent(&id)?;
                ensure!(
                    record.id == id
                        && !record.archived
                        && !db.workspace(&record.workspace_id)?.archived,
                    "voice target unavailable"
                );
                Ok((
                    record.workspace_id,
                    matches!(record.status.as_str(), "running" | "initializing"),
                ))
            })
            .await?;
        let scope = json!({"agentId":agent,"id":agent,"workspaceId":workspace});
        actor.check(self.policy.as_ref(), "connect", &Value::Null)?;
        for method in [
            "agent.get",
            "voice.listen",
            "voice.transcribe",
            "agent.send",
        ] {
            actor.check(self.policy.as_ref(), method, &scope)?;
        }
        let settings = self.config.read().await;
        ensure!(
            settings.voice_input && settings.dictation.as_ref() == Some(expected),
            "live voice configuration changed"
        );
        Ok(running)
    }
}

impl Input {
    pub(super) async fn bind(host: &Host, actor: &Principal, agent: &str) -> Result<Option<Self>> {
        let command = {
            let config = host.config.read().await;
            if !config.voice_input {
                return Ok(None);
            }
            config
                .dictation
                .clone()
                .context("voice input is not configured")?
        };
        host.input_access(actor, agent, &command).await?;
        Ok(Some(Self {
            command,
            detector: Detector::default(),
            recognition: FuturesOrdered::new(),
        }))
    }

    async fn next(&mut self) -> Result<String> {
        if let Some(outcome) = self.recognition.next().await {
            return outcome;
        }
        std::future::pending().await
    }

    pub(super) fn command(&self) -> &Command {
        &self.command
    }

    fn decode(detector: &mut Detector, m: &Value) -> Result<Vec<Event>> {
        ensure!(
            m.as_object().is_some_and(|obj| obj
                .keys()
                .all(|k| matches!(k.as_str(), "type" | "audio" | "format" | "isLast"))),
            "unexpected voice audio fields"
        );
        ensure!(m["format"] == FORMAT, "unsupported voice format");
        let last = m["isLast"].as_bool().context("missing voice final flag")?;
        let text = m["audio"]
            .as_str()
            .filter(|s| s.len() <= MAX_CHUNK.div_ceil(3) * 4)
            .context("invalid voice data")?;
        let pcm = STANDARD.decode(text).context("invalid voice encoding")?;
        ensure!(pcm.len() <= MAX_CHUNK, "voice chunk too large");
        detector.push(&pcm, last)
    }

    fn reset(&mut self) {
        self.detector = Detector::default();
        self.recognition = FuturesOrdered::new();
    }
}

impl Listener {
    pub(crate) async fn incoming(&mut self) -> Arrival {
        if let Some(binding) = self.0.as_mut() {
            tokio::select! {
                Some(audio)=binding.rx.recv()=>return Arrival::Playback(audio),
                result=async {
                    match &mut binding.input {
                        Some(input)=>input.next().await,
                        None=>std::future::pending().await,
                    }
                }=>return Arrival::Transcript(result),
            }
        }
        std::future::pending().await
    }

    // Re-evaluate after recognition: permissions or the active provider
    // configuration may have changed while the external command was running.
    pub(crate) async fn spoken(
        &mut self,
        actor: &Principal,
        result: Result<String>,
    ) -> Result<Value> {
        let text = result?;
        let binding = self.0.as_mut().context("voice not bound")?;
        let input = binding.input.as_ref().context("voice input disabled")?;
        let agent = &binding.agent;
        let host = &binding.host;
        host.input_access(actor, agent, &input.command).await?;
        let id = pilsner_domain::id("speech");
        if !text.is_empty() {
            let args =
                json!({"id":agent,"prompt":text,"clientMessageId":id,"activeTurnBehavior":"queue"});
            host.prompt_action(actor.clone(), "agent.send", &args, id.clone())
                .await?;
        }
        Ok(json!({"text":text,"requestId":id}))
    }

    pub(crate) async fn interrupt(&mut self, actor: &Principal) -> Result<()> {
        self.abort();
        if let Some(binding) = self.0.as_mut()
            && let Some(input) = &mut binding.input
        {
            input.reset();
            binding
                .host
                .stop_agent(&binding.agent, Some((actor, "agent.stop")))
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn chunk(&mut self, actor: &Principal, m: &Value) -> Result<Vec<bool>> {
        let binding = self.0.as_mut().context("no active voice agent")?;
        let input = binding.input.as_mut().context("voice input disabled")?;
        // Commit the detector only after admitting the whole frame. A rejected
        // onset must never become a valid utterance when access is restored.
        let mut detector = std::mem::take(&mut input.detector);
        let events = Input::decode(&mut detector, m)?;
        let finished = events
            .iter()
            .filter(|e| matches!(e, Event::Finished(_)))
            .count();
        let open = usize::from(matches!(events.last(), Some(Event::Started)));
        ensure!(
            input.recognition.len() + finished + open <= MAX_PENDING,
            "voice recognition backlog full"
        );
        let host = &binding.host;
        let cancel_playback = events.iter().any(|e| matches!(e, Event::Started));
        if !events.is_empty() {
            let running = host
                .input_access(actor, &binding.agent, &input.command)
                .await?;
            if cancel_playback && running {
                host.stop_agent(&binding.agent, Some((actor, "agent.stop")))
                    .await?;
            }
        }
        input.detector = detector;
        let mut states = Vec::new();
        for ev in events {
            match ev {
                Event::Started => states.push(true),
                Event::Finished(bytes) => {
                    let command = input.command.clone();
                    let recognition =
                        async move { crate::dictation::recognize(&command, RATE, bytes).await };
                    input.recognition.push_back(Box::pin(recognition));
                    states.push(false);
                }
            }
        }
        if cancel_playback {
            self.abort();
        }
        Ok(states)
    }
}
