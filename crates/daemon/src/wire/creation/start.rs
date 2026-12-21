//! Track the exact first queue row across registration, provider startup and cancellation.
use super::*;
use std::sync::Mutex;

pub(crate) struct Registered {
    pub id: String,
    pub start: Option<Start>,
}

#[derive(Default, Clone)]
pub(crate) struct Starts(Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>);

pub(crate) struct Start {
    starts: Starts,
    message: String,
    pub(super) signal: oneshot::Receiver<bool>,
}

impl Starts {
    pub fn watch(&self, message: &str) -> Start {
        let (tx, signal) = oneshot::channel();
        self.0.lock().unwrap().insert(message.to_owned(), tx);
        Start {
            starts: self.clone(),
            message: message.into(),
            signal,
        }
    }

    pub fn report(&self, message: &str, started: bool) {
        if let Some(sender) = self.0.lock().unwrap().remove(message) {
            let _ = sender.send(started);
        }
    }
}

impl Drop for Start {
    fn drop(&mut self) {
        self.starts.0.lock().unwrap().remove(&self.message);
    }
}

impl Start {
    pub(super) async fn admitted(&mut self, h: &Host, agent: &str) -> Result<bool> {
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await;
        loop {
            tokio::select! {
                biased;
                result = &mut self.signal => return result.context("provider startup interrupted"),
                _ = interval.tick() => {
                    let message = self.message.clone();
                    let agent = agent.to_owned();
                    if h.db.call(move |db| db.creation_prompt_held(&agent, &message)).await? {
                        return Ok(false);
                    }
                }
            }
        }
    }
}
