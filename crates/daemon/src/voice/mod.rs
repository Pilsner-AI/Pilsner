//! An output route belongs to one authenticated physical socket, never a client ID.
mod input;
mod segment;
mod synthesis;

pub(super) use input::Arrival;
pub(super) use synthesis::speak as synthesize_backend;

use super::*;
use crate::access::{Origin, Principal};
use crate::speech_settings::{Backend, Kind};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::sync::Mutex as Registry;
use tokio::sync::Semaphore;

const MAX_ROUTES: usize = 32;
const PLAYBACK_LIMIT: Duration = Duration::from_secs(300);
static SYNTHESIZERS: Semaphore = Semaphore::const_new(2);

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Command {
    pub(super) executable: PathBuf,
    #[serde(default)]
    pub(super) args: Vec<String>,
}

impl Command {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.executable.is_absolute() && self.executable.is_file(),
            "speech executable must be an absolute path to a file"
        );
        ensure!(
            self.args.len() <= 64
                && self
                    .args
                    .iter()
                    .all(|a| a.len() <= 4096 && !a.contains('\0')),
            "invalid speech command arguments"
        );
        Ok(())
    }
}

struct Route {
    tx: mpsc::Sender<Audio>,
    busy: Arc<Semaphore>,
    abort: watch::Sender<()>,
}

#[derive(Default)]
pub(super) struct Outputs(Registry<HashMap<String, Route>>);

struct Binding {
    host: Arc<Host>,
    agent: String,
    rx: mpsc::Receiver<Audio>,
    pending: Option<(String, oneshot::Sender<()>)>,
    input: Option<input::Input>,
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.host.voice.0.lock().unwrap().remove(&self.agent);
    }
}

#[derive(Default)]
pub(super) struct Listener(Option<Binding>);

pub(super) struct Audio {
    caller: Principal,
    command: Backend,
    wav: Vec<u8>,
    played: oneshot::Sender<()>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Speech {
    agent_id: String,
    workspace_id: String,
    text: String,
}

impl Host {
    async fn voice_scope(
        &self,
        principal: &Principal,
        agent: &str,
        workspace: Option<&str>,
        action: &str,
    ) -> Result<Backend> {
        ensure!(
            !agent.is_empty() && agent.len() <= 256,
            "invalid voice target"
        );
        let agent = agent.to_owned();
        let record = self
            .db
            .call(move |db| {
                let a = db.agent(&agent)?;
                ensure!(
                    a.id == agent && !a.archived && !db.workspace(&a.workspace_id)?.archived,
                    "voice target is unavailable"
                );
                Ok(a)
            })
            .await?;
        ensure!(
            workspace.is_none_or(|id| id == record.workspace_id),
            "voice workspace mismatch"
        );
        let scope = json!({"id":record.id,"agentId":record.id,"workspaceId":record.workspace_id});
        principal.check(self.policy.as_ref(), "agent.get", &scope)?;
        principal.check(self.policy.as_ref(), action, &scope)?;
        self.config
            .read()
            .await
            .speech_backend(Kind::VoiceOut)
            .context("voice output is not configured")
    }

    pub(super) async fn speak(&self, caller: Principal, input: Value) -> Result<Value> {
        ensure!(
            caller.session.is_none()
                && matches!(
                    caller.origin,
                    Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
                ),
            "local agent tool session required"
        );
        let request: Speech = serde_json::from_value(input).context("invalid voice request")?;
        let text = request.text.trim();
        ensure!(
            (1..=4000).contains(&text.encode_utf16().count()),
            "invalid speech length"
        );
        let agent = &request.agent_id;
        let command = self
            .voice_scope(&caller, agent, Some(&request.workspace_id), "voice.speak")
            .await?;
        let (tx, mut abort, _busy) = {
            let outputs = self.voice.0.lock().unwrap();
            let route = outputs
                .get(agent)
                .context("no voice output for this agent")?;
            (
                route.tx.clone(),
                route.abort.subscribe(),
                route
                    .busy
                    .clone()
                    .try_acquire_owned()
                    .context("voice playback already in progress")?,
            )
        };

        let work = async {
            let wav = {
                let _permit = SYNTHESIZERS
                    .try_acquire()
                    .context("voice synthesizers are busy")?;
                synthesize_backend(&command, text).await?
            };
            let (played, received) = oneshot::channel();
            tx.try_send(Audio {
                caller,
                command,
                wav,
                played,
            })
            .map_err(|_| anyhow::anyhow!("voice listener unavailable"))?;
            received.await.context("playback not acknowledged")?;
            Ok(json!({"ok":true}))
        };
        tokio::select! {
            biased;
            _ = abort.changed() => anyhow::bail!("playback cancelled"),
            result = tokio::time::timeout(PLAYBACK_LIMIT, work) => result.context("playback timed out")?,
        }
    }
}

impl Listener {
    pub(super) async fn mode(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        message: &Value,
    ) -> Value {
        let result = self.set(host, actor, message).await;
        json!({"requestId":message["requestId"],"enabled":self.0.is_some(),
               "agentId":self.0.as_ref().map(|b| b.agent.as_str()),
               "accepted":result.is_ok(),"error":result.err().map(|e|e.to_string())})
    }

    async fn set(&mut self, host: &Arc<Host>, actor: &Principal, message: &Value) -> Result<()> {
        if !message["enabled"].as_bool().context("missing voice mode")? {
            self.0 = None;
            return Ok(());
        }
        let agent = message["agentId"].as_str().context("missing voice agent")?;
        host.voice_scope(actor, agent, None, "voice.listen").await?;
        let input = input::Input::bind(host, actor, agent).await?;
        if let Some(binding) = &mut self.0
            && binding.agent == agent
        {
            if binding.input.as_ref().map(input::Input::command)
                != input.as_ref().map(input::Input::command)
            {
                binding.input = input;
            }
            return Ok(());
        }
        let (tx, rx) = mpsc::channel(1);
        {
            let mut routes = host.voice.0.lock().unwrap();
            ensure!(
                !routes.contains_key(agent),
                "voice agent already has a listener"
            );
            ensure!(routes.len() < MAX_ROUTES, "voice listener limit reached");
            routes.insert(
                agent.to_owned(),
                Route {
                    tx,
                    busy: Arc::new(Semaphore::new(1)),
                    abort: watch::channel(()).0,
                },
            );
        }
        self.0 = Some(Binding {
            host: host.clone(),
            agent: agent.to_owned(),
            rx,
            pending: None,
            input,
        });
        Ok(())
    }

    pub(super) async fn deliver(&mut self, actor: &Principal, audio: Audio) -> Result<Value> {
        let binding = self.0.as_mut().context("voice listener gone")?;
        let host = &binding.host;
        let command = host
            .voice_scope(actor, &binding.agent, None, "voice.listen")
            .await?;
        ensure!(
            host.voice_scope(&audio.caller, &binding.agent, None, "voice.speak")
                .await?
                == audio.command
                && command == audio.command
                && !audio.played.is_closed(),
            "voice output no longer authorized"
        );
        let id = pilsner_domain::id("audio");
        let data = STANDARD.encode(audio.wav);
        binding.pending = Some((id.clone(), audio.played));
        Ok(json!({"audio":data,"format":"wav","id":id,"isVoiceMode":true}))
    }

    pub(super) fn played(&mut self, id: Option<&str>) {
        if let Some(binding) = &mut self.0
            && binding
                .pending
                .as_ref()
                .is_some_and(|(key, _)| id == Some(key.as_str()))
            && let Some((_, ack)) = binding.pending.take()
        {
            let _ = ack.send(());
        }
    }

    pub(super) fn abort(&mut self) {
        if let Some(binding) = &mut self.0 {
            if let Some(route) = binding.host.voice.0.lock().unwrap().get(&binding.agent) {
                route.abort.send_replace(());
            }
            binding.pending = None;
            while binding.rx.try_recv().is_ok() {}
        }
    }
}
